<template>
  <div v-if="allowed">
    <q-linear-progress v-if="loading" indeterminate />
    <q-banner v-else-if="failed" role="alert" class="bg-solaire-red-light rounded-borders">
      {{ t('webmail.failed') }}
      <template #action><q-btn color="primary" :label="t('webmail.retry')" @click="load" /></template>
    </q-banner>
    <div v-else-if="!current" class="column items-center q-py-xl q-gutter-md">
      <q-icon name="mail_outline" size="48px" color="primary" />
      <div class="text-subtitle1">{{ t('webmail.noAccount') }}</div>
      <MailShares @open="openShare" />
      <q-btn v-if="canConfigure" icon="settings" color="primary" :label="t('webmail.configure')" to="/services?tab=connections" />
      <q-btn v-else color="primary" icon="refresh" :label="t('mailJournal.refresh')" @click="load" />
    </div>
    <MailboxView v-else :key="mailboxKey" v-model:sidebar="sidebar" v-model:list="list"
      :account="current" :editable="editable" :force-reload="forceReload" :refresh-version="refreshVersion"
      @refresh-accounts="loadAccounts(true)" @reload="reload">
      <template #account>
        <q-select v-if="options.length" :model-value="selected" outlined dense emit-value map-options :options="options"
          :display-value="current.shared ? current.service : undefined" @update:model-value="selectMailbox"
          :label="t('webmail.account')" :aria-label="t('webmail.account')" class="col" options-dense
          :title="current.shared ? current.owner : [current.owner, current.email || current.service].join(' · ')">
          <template #prepend>
            <q-icon v-if="current.shared" name="folder_shared" />
            <MailAccountAvatar v-else :account="current" size="26px" aria-hidden="true" />
          </template>
          <template #option="slot">
            <q-item-label v-if="slot.opt.heading" header class="text-weight-bold" role="presentation">
              {{ slot.opt.heading }}
            </q-item-label>
            <q-item v-bind="slot.itemProps" :class="{ 'q-virtual-scroll--with-prev': slot.opt.heading }">
              <q-item-section avatar aria-hidden="true">
                <MailAccountAvatar :account="slot.opt.account" size="32px" />
              </q-item-section>
              <q-item-section>
                <q-item-label>{{ slot.opt.label }}</q-item-label>
                <q-item-label v-if="slot.opt.caption" caption>{{ slot.opt.caption }}</q-item-label>
              </q-item-section>
            </q-item>
          </template>
        </q-select>
        <span v-else class="col ellipsis">{{ current.service }}</span>
        <MailShares @open="openShare" />
      </template>
    </MailboxView>
  </div>
</template>

<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onDeactivated, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useQuasar } from 'quasar'
import { isAxiosError } from 'axios'
import { AUTH_TOKEN_CHANGED_EVENT, sessionGeneration } from '@/core/api'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { useWorkspaceOwner } from '@/core/util/composition/workspace/workspaceAccounts'
import { CONNECTIONS_CHANGED_EVENT } from '../../contracts'
import { webmail, type MailAccount, type MailShareSource } from '../../services/webmail'
import MailAccountAvatar from './MailAccountAvatar.vue'
import MailShares from './MailShares.vue'
import MailboxView from './MailboxView.vue'

const { t } = useI18n()
const $q = useQuasar()
const viewer = useWorkspaceOwner()
const access = usePrivilegeStore()
const editable = computed(() => access.hasPrivilege(privileges.MAIL_EDIT))
const allowed = computed(() => editable.value || access.hasPrivilege(privileges.MAIL_ACCESS))
const canConfigure = computed(() => access.hasPrivilege(privileges.CONNECTION_EDIT))
const global = computed(() => access.hasPrivilege(privileges.AGENT_MANAGE_ALL))
const accounts = ref<MailAccount[]>([])
const delegated = ref<MailShareSource | null>(null)
const selected = ref<number | null>(null)
const sidebar = ref(23)
const list = ref(39)
const options = computed(() => {
  const mine = accounts.value.filter(a => a.agent_id === null)
  const agents = accounts.value.filter(a => a.agent_id !== null)
  return [mine, agents].flatMap(group => group.map((account, index) => ({
    value: account.id,
    account,
    heading: index === 0 ? t(account.agent_id ? 'resourceSharing.agents' : 'connection.personal.me') : '',
    label: [account.agent_id ? account.owner : t('connection.personal.me'), account.email || account.service].join(' · '),
    caption: account.email ? account.service : '',
  })))
})
const current = computed<MailAccount | undefined>(() => {
  const source = delegated.value
  if (!source) return accounts.value.find(a => a.id === selected.value)
  return { id: source.id, service: source.service, owner: [t('webmail.shared'), source.service].join(' · '), shared: true,
    user_id: null, agent_id: null, avatar_url: null, has_avatar: false, email: null }
})
const mailboxKey = computed(() => {
  const account = current.value
  return account && JSON.stringify([account.id, account.agent_id, account.user_id, account.service, account.email, account.shared])
})
const refreshVersion = ref(0)
function openShare(source: MailShareSource) {
  selected.value = null
  delegated.value = source
}
function selectMailbox(id: number) {
  forceReload.value = false
  delegated.value = null
  selected.value = id
}
const loading = ref(false)
const forceReload = ref(false)
const failed = ref(false)
const active = ref(true)
let session = sessionGeneration()
let pending: AbortController | undefined
function sessionChanged() {
  if (session === sessionGeneration()) return
  session = sessionGeneration()
  selected.value = null
  delegated.value = null
  void load()
}
function reload() { forceReload.value = true; void load() }
function load() { return loadAccounts(false) }
async function loadAccounts(preserve: boolean) {
  pending?.abort()
  const request = pending = new AbortController()
  const previous = preserve ? mailboxKey.value : undefined
  if (!previous) accounts.value = []
  failed.value = false
  const user = viewer.value
  if (!active.value || !allowed.value || !user) {
    delegated.value = null
    loading.value = false
    return
  }
  loading.value = !previous
  try {
    const rows = await webmail.accounts(request.signal)
    if (request.signal.aborted) return
    accounts.value = rows.filter(a => !a.shared && (a.agent_id != null ? a.user_id == null : a.user_id === user))
    if (!current.value) selected.value = accounts.value[0]?.id ?? null
    if (previous && previous === mailboxKey.value) refreshVersion.value++
  } catch (error) {
    if (request.signal.aborted) return
    if (previous && isAxiosError(error) && (!error.response || error.response.status >= 500)) {
      $q.notify({ type: 'warning', message: t('webmail.syncFailed') })
    } else {
      accounts.value = []
      delegated.value = null
      failed.value = true
    }
  } finally {
    if (!request.signal.aborted) loading.value = false
  }
}
watch([allowed, editable, global, active], load, { immediate: true, flush: 'sync' })
watch(viewer, () => {
  delegated.value = null
  selected.value = null
  void load()
}, { flush: 'sync' })
onActivated(() => { active.value = true })
onDeactivated(() => { active.value = false })
onMounted(() => {
  window.addEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
  window.addEventListener(CONNECTIONS_CHANGED_EVENT, reload)
})
onBeforeUnmount(() => {
  pending?.abort()
  window.removeEventListener(AUTH_TOKEN_CHANGED_EVENT, sessionChanged)
  window.removeEventListener(CONNECTIONS_CHANGED_EVENT, reload)
})
</script>
