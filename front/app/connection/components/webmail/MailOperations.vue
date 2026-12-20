<template>
  <q-expansion-item v-if="allowed" v-model="expanded" icon="account_tree" :label="t('webmail.operations')"
    class="rounded-borders q-mt-md bg-solaire-iris-light" @show="load">
    <q-linear-progress v-if="loading" indeterminate />
    <div class="q-px-md q-pb-sm">
      <div class="row items-center no-wrap">
        <span v-if="failed" role="alert">{{ t('webmail.failed') }}</span>
        <span v-else-if="!loading && !items.length" class="text-caption">{{ t('webmail.noOperations') }}</span>
        <q-space />
        <q-btn flat round dense icon="refresh" :aria-label="t('mailJournal.refresh')" :disable="loading" @click="load" />
      </div>
      <q-list separator>
        <q-item v-for="item in items" :key="item.kind + item.id" clickable @click="open(item)">
          <q-item-section>
            <q-item-label class="text-weight-medium">{{ item.label || item.id }}</q-item-label>
            <q-item-label caption>{{ t('webmail.' + item.kind) }} · {{ new Date(item.created_at).toLocaleString(locale) }}</q-item-label>
          </q-item-section>
          <q-item-section side><q-badge color="primary">{{ status(item.status) }}</q-badge></q-item-section>
          <q-item-section side><q-icon name="chevron_right" /></q-item-section>
        </q-item>
      </q-list>
    </div>
    <ResourceDetailDialog v-if="detail" :target="detail" @close="detail = null" @changed="load" />
  </q-expansion-item>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { privileges, usePrivilegeStore } from '@/core/authorize'
import { ResourceDetailDialog, type ResourceDetailTarget } from '@/core/util'
import { webmail, type Activity } from '../../services/webmail'

const props = defineProps<{ personal?: boolean; linked?: boolean; version?: number; target: { receipt_id: string } | { connection_id: number; message_ref: string } }>()
const { t, te, locale } = useI18n()
const access = usePrivilegeStore()
const work = computed(() => access.hasAnyPrivilege([privileges.WORK_ACCESS, privileges.WORK_EDIT]))
const allowed = computed(() => work.value || !!props.linked && process.value)
const process = computed(() => access.hasAnyPrivilege([privileges.PROCESS_READ, privileges.PROCESS_ADMIN]))
const expanded = ref(false)
const detail = ref<ResourceDetailTarget | null>(null)
const items = ref<Activity[]>([])
const loading = ref(false)
const failed = ref(false)
let current: AbortController | undefined
const status = (value: string) => te('webmail.states.' + value) ? t('webmail.states.' + value) : value

function open(item: Activity) {
  const kind = item.kind === 'work' ? 'work' : item.engine === 'galaris' ? 'process_run' : 'external_process_run'
  detail.value = { kind, id: item.id, title: item.label }
}
async function load() {
  current?.abort()
  const request = current = new AbortController()
  failed.value = false
  loading.value = true
  items.value = []
  try {
    const target = props.target
    const sources = await Promise.allSettled([
      !props.personal && work.value ? webmail.operations(target, request.signal) : [],
      props.linked && 'connection_id' in target ? webmail.activity(target.connection_id, target.message_ref, request.signal) : [],
    ])
    if (request.signal.aborted) return
    failed.value = sources.some(result => result.status === 'rejected')
    const combined = sources.flatMap(result => result.status === 'fulfilled' ? result.value : [])
    const rows = [...new Map(combined.map(row => [row.kind + row.id, row])).values()]
    items.value = rows.filter(row => row.kind === 'work' ? work.value : process.value)
      .sort((a,b) => Date.parse(b.created_at) - Date.parse(a.created_at))
  } catch {
    if (!request.signal.aborted) failed.value = true
  } finally {
    if (!request.signal.aborted) loading.value = false
  }
}
watch(() => props.version, () => { if (expanded.value) void load(); else expanded.value = true })
watch([allowed, process, work], () => {
  current?.abort()
  detail.value = null
  items.value = []
  expanded.value = false
})
onBeforeUnmount(() => current?.abort())
</script>
