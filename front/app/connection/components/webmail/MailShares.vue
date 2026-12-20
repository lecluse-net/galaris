<template>
  <q-btn flat round dense color="primary" icon="folder_shared" :aria-label="t('webmail.shared')">
    <q-tooltip>{{ t('webmail.shared') }}</q-tooltip>
    <q-menu @before-show="load" @hide="pending?.abort()">
      <q-list dense padding>
        <q-item-label header>{{ t('webmail.shared') }}</q-item-label>
        <q-linear-progress v-if="loading" indeterminate />
        <q-item v-else-if="failed" clickable @click="load">
          <q-item-section>{{ t('webmail.failed') }} {{ t('webmail.retry') }}</q-item-section>
        </q-item>
        <q-item v-else-if="!sources.length">
          <q-item-section>{{ t('webmail.noShares') }}</q-item-section>
        </q-item>
        <template v-else>
          <q-item v-for="source in sources" :key="source.id" v-close-popup clickable @click="emit('open', source)">
            <q-item-section>
              <q-item-label>{{ source.service }}</q-item-label>
              <q-item-label v-if="source.folders.length" caption lines="2">{{ source.folders.join(', ') }}</q-item-label>
              <q-item-label v-if="source.messages" caption>{{ t('webmail.sharedMessages', { count: source.messages }) }}</q-item-label>
            </q-item-section>
          </q-item>
        </template>
      </q-list>
    </q-menu>
  </q-btn>
</template>

<script setup lang="ts">
import { onBeforeUnmount, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { webmail, type MailShareSource } from '../../services/webmail'

const emit = defineEmits<{ open: [source: MailShareSource] }>()
const { t } = useI18n()
const sources = ref<MailShareSource[]>([])
const loading = ref(false)
const failed = ref(false)
let pending: AbortController | undefined

async function load() {
  pending?.abort()
  const request = pending = new AbortController()
  loading.value = true
  failed.value = false
  try {
    const rows = await webmail.sharedSources(request.signal)
    if (!request.signal.aborted) sources.value = rows
  } catch {
    if (!request.signal.aborted) failed.value = true
  } finally {
    if (!request.signal.aborted) loading.value = false
  }
}
onBeforeUnmount(() => pending?.abort())
</script>
