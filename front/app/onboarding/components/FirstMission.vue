<template>
  <q-card tag="section" flat bordered class="q-my-lg" :aria-label="t('onboarding.mission.title')">
    <q-card-section>
      <h2 class="text-h6 q-my-none">{{ t('onboarding.mission.title') }}</h2>
      <p>{{ t('onboarding.mission.description') }}</p>
      <p v-if="!canUseMission">{{ t('onboarding.mission.permission') }}</p>
      <template v-else>
        <q-banner v-if="error" role="alert" class="q-mb-md">{{ t('onboarding.mission.error') }}
          <template #action><q-btn color="primary" outline :label="t('common.retry')" @click="retry" /></template>
        </q-banner>
        <template v-if="!job">
          <q-select v-model="agentId" outlined emit-value map-options :options="agents" option-label="display_name" option-value="agent_id" :option-disable="inactiveAgent"
            :loading="agentsLoading" :label="t('onboarding.mission.agent')" class="q-mb-md" :disable="busy">
            <template #option="scope">
              <q-item-label v-if="scope.opt.team_heading || scope.opt.without_team" header class="text-weight-bold">
                {{ scope.opt.without_team ? t('agent.noGroup') : scope.opt.team_heading }}
              </q-item-label>
              <q-item v-bind="scope.itemProps" :class="{ 'q-virtual-scroll--with-prev': scope.opt.team_heading || scope.opt.without_team }">
                <q-item-section>
                  <q-item-label>{{ scope.opt.display_name }}</q-item-label>
                  <q-item-label v-if="!scope.opt.active" caption>{{ t('agent.selectionUnavailable') }}</q-item-label>
                </q-item-section>
              </q-item>
            </template>
          </q-select>
          <p v-if="!agentsLoading && !agents.some(agent => agent.active)">{{ t('onboarding.mission.noAgent') }}</p>
          <q-select v-model="kind" outlined emit-value map-options :options="choices" :label="t('onboarding.mission.kind')" class="q-mb-md" :disable="busy" />
          <q-input v-model="text" type="textarea" outlined :label="t('onboarding.mission.request')" :disable="busy" maxlength="8000" />
          <p class="text-caption q-mt-sm">{{ t('onboarding.mission.cost') }}</p>
          <q-btn color="primary" :label="t('onboarding.mission.start')" :loading="busy" :disable="!selectedAgent || !text.trim()" @click="start" />
        </template>
        <template v-else>
          <p role="status">{{ t(`onboarding.mission.states.${state}`) }}</p>
          <q-list v-if="documents.length" bordered>
            <q-item v-for="document in documents" :key="document.id" clickable :to="`/documents?document_id=${encodeURIComponent(document.id)}`">
              <q-item-section avatar><q-icon name="description" /></q-item-section><q-item-section>{{ document.label }}</q-item-section>
            </q-item>
          </q-list>
          <q-card-actions>
            <q-btn outline color="primary" :label="t('onboarding.mission.open')" :to="`/chat?room=${encodeURIComponent(job.room)}`" />
            <q-btn color="primary" outline icon="refresh" :label="t('onboarding.mission.refresh')" :loading="busy" @click="retry" />
            <q-btn color="primary" v-if="state === 'complete'" outline :label="t('onboarding.mission.again')" @click="reset" />
          </q-card-actions>
        </template>
      </template>
    </q-card-section>
  </q-card>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { sessionGeneration } from '@/core/api'
import { useAuthStore } from '@/core/user'
import { createVisiblePoller, onReadSessionChanged } from '@/core/util/facade'
import { firstMissionService, type MissionAgent, type MissionJob, type MissionWork, type MissionDocument } from '../services/firstMissionService'

const { t, locale } = useI18n(), access = usePrivilegeStore(), auth = useAuthStore()
const canChat = computed(() => access.hasPrivilege(privileges.CHAT_ACCESS))
const canUseMission = computed(() => canChat.value && access.hasPrivilege(privileges.CHAT_MANAGE)
  && access.hasPrivilege(privileges.CHAT_SEND)
  && (access.hasPrivilege(privileges.WORK_ACCESS) || access.hasPrivilege(privileges.WORK_EDIT))
  && (access.hasPrivilege(privileges.DOCUMENT_ACCESS) || access.hasPrivilege(privileges.DOCUMENT_EDIT) || access.hasPrivilege(privileges.DOCUMENT_ADMIN)))
const agents = ref<MissionAgent[]>([]), agentId = ref<number | null>(null), agentsLoading = ref(false), busy = ref(false), error = ref(false)
const inactiveAgent = (agent: MissionAgent | null): boolean => agent?.active === false
const selectedAgent = computed(() => agents.value.find(agent => agent.active && agent.agent_id === agentId.value))
const kind = ref('summary'), text = ref(''), job = ref<MissionJob | null>(null), work_items = ref<MissionWork[]>([]), documents = ref<MissionDocument[]>([])
const choices = computed(() => ['summary', 'brief', 'plan'].map(value => ({ value, label: t(`onboarding.mission.kinds.${value}`) })))
const state = computed(() => {
  if (!job.value?.message) return 'sending'
  if (work_items.value.some(work => work.status === 'ERROR')) return 'failed'
  if (work_items.value.some(work => work.paused)) return 'waiting'
  if (work_items.value.length && work_items.value.every(work => work.status === 'SUCCESS')) return documents.value.length ? 'complete' : 'missing'
  return 'running'
})
let controller: AbortController | undefined, disposed = false
let monitor: ReturnType<typeof createVisiblePoller> | undefined
let contextVersion = 0
const storageKey = () => `galaris:first-mission:${auth.user?.id ?? 'unknown'}`
function save(): void { try { if (job.value) sessionStorage.setItem(storageKey(), JSON.stringify(job.value)); else sessionStorage.removeItem(storageKey()) } catch { /* The live mission remains usable without storage. */ } }
function restore(): void {
  try {
    const value: unknown = JSON.parse(sessionStorage.getItem(storageKey()) ?? 'null')
    if (typeof value !== 'object' || value === null) return
    const saved = value as Partial<MissionJob>
    if (typeof saved.room === 'string' && /^[0-9a-f-]{36}$/i.test(saved.room) && typeof saved.client === 'string'
      && typeof saved.text === 'string' && (saved.message === null || typeof saved.message === 'string')) job.value = saved as MissionJob
  } catch { /* Ignore obsolete or unavailable session storage. */ }
}
function stopReads(): void {
  controller?.abort()
  controller = undefined
  monitor?.stop()
  monitor = undefined
}
function reset(): void {
  stopReads()
  job.value = null; work_items.value = []; documents.value = []; error.value = false; save()
  if (!agents.value.length && canUseMission.value) void load()
}
async function load(): Promise<void> {
  controller?.abort(); const request = new AbortController(); controller = request
  agentsLoading.value = true; error.value = false
  try { const result = await firstMissionService.agents(request.signal); if (!request.signal.aborted) { agents.value = result; if (!selectedAgent.value) agentId.value = result.find(agent => agent.active)?.agent_id ?? null } }
  catch { if (!request.signal.aborted) error.value = true }
  finally { if (!request.signal.aborted) agentsLoading.value = false }
}
async function progress(): Promise<void> {
  if (!job.value?.message || !canUseMission.value || disposed) return
  controller?.abort(); const request = new AbortController(); controller = request
  const current = job.value
  try { const result = await firstMissionService.progress(current, request.signal)
    if (!request.signal.aborted && job.value === current) { work_items.value = result.work_items; documents.value = result.documents; error.value = false } }
  catch { if (!request.signal.aborted) error.value = true }
}
function refreshProgress(): void {
  monitor ??= createVisiblePoller(progress, () => ['complete', 'failed', 'missing'].includes(state.value) ? null : 5000)
  void monitor.refresh()
}
async function send(): Promise<void> {
  if (!job.value || busy.value || !canUseMission.value) return
  const current = job.value, session = sessionGeneration()
  const version = contextVersion
  busy.value = true; error.value = false
  try { const id = await firstMissionService.send(current, locale.value)
    if (disposed || version !== contextVersion || session !== sessionGeneration() || job.value !== current) return
    current.message = id; save(); refreshProgress() }
  catch { if (!disposed && version === contextVersion && session === sessionGeneration()) error.value = true }
  finally { if (!disposed && version === contextVersion && session === sessionGeneration()) busy.value = false }
}
async function start(): Promise<void> {
  const agent = selectedAgent.value
  if (!agent || busy.value || !text.value.trim() || !canUseMission.value) return
  busy.value = true; error.value = false
  const session = sessionGeneration(), prompt = text.value
  const version = contextVersion
  try { const room = await firstMissionService.createRoom(agent.agent_id, t('onboarding.mission.room'))
    if (disposed || version !== contextVersion || session !== sessionGeneration()) return
    job.value = { room, client: crypto.randomUUID(), text: prompt, message: null }; save()
  } catch { if (!disposed && version === contextVersion && session === sessionGeneration()) error.value = true }
  finally { if (!disposed && version === contextVersion && session === sessionGeneration()) busy.value = false }
  if (job.value && version === contextVersion && session === sessionGeneration() && !disposed) await send()
}
function retry(): void { if (job.value) { if (job.value.message) refreshProgress(); else void send() } else void load() }
function clearMission(): void {
  contextVersion++
  stopReads()
  job.value = null; work_items.value = []; documents.value = []; agents.value = []; agentId.value = null
  agentsLoading.value = false; busy.value = false; error.value = false
}
const stopSession = onReadSessionChanged(() => {
  clearMission()
  text.value = t(`onboarding.mission.prompts.${kind.value}`)
})
watch([kind, locale], () => { if (!job.value && !busy.value) text.value = t(`onboarding.mission.prompts.${kind.value}`) }, { immediate: true })
watch([canUseMission, () => access.loaded, () => access.privileges, () => auth.user?.id], ([allowed, loaded, , owner]) => {
  clearMission()
  if (!allowed || !loaded || owner == null || !auth.isAuthenticated) return
  restore()
  if (job.value?.message) refreshProgress()
  else if (!job.value) void load()
}, { immediate: true, deep: true })
onBeforeUnmount(() => { disposed = true; stopReads(); stopSession() })
</script>
