<template>
  <q-card flat bordered>
    <q-card-section class="row items-center q-gutter-sm">
      <q-icon name="link" color="primary" size="sm" />
      <div class="text-subtitle1 text-weight-medium">{{ t('llm.chatGptPersonalTitle') }}</div>
    </q-card-section>
    <q-separator />
    <q-card-section>
      <q-linear-progress v-if="loading" indeterminate />
      <p>{{ t('llm.chatGptPersonalIntro') }}</p>
      <p v-if="error" role="alert">{{ error }}</p>
      <q-btn v-if="!loaded && !loading" color="primary" :label="t('personalVoice.retry')" @click="load" />
      <template v-if="loaded">
        <p role="status">{{ t(connected ? 'llm.externalAccountConnected' : 'llm.externalAccountNotConnected') }}</p>
        <template v-if="!connected">
          <a href="https://openai.com/policies/sign-in-with-chatgpt-terms/" target="_blank" rel="noopener noreferrer">
            {{ t('llm.chatGptTermsLink') }}
          </a>
          <div class="q-mt-sm">
            <q-checkbox v-model="consent" :label="t('llm.chatGptAcknowledge')" :disable="busy" />
          </div>
        </template>
        <div class="row q-gutter-sm q-mt-sm">
          <q-btn v-if="!connected" color="primary" icon="login" :loading="busy" :disable="!consent"
            :label="t('llm.connectExternalAccount')" @click="connect" />
          <q-btn v-if="connection?.oauth_connected" color="negative" icon="logout" :loading="busy"
            :label="t('llm.disconnectExternalAccount')" @click="confirmDisconnect = true" />
        </div>
      </template>
    </q-card-section>
    <ProviderDeviceDialog ref="deviceDialog" @connected="load" />
    <q-dialog v-model="confirmDisconnect" data-confirmation>
      <q-card class="galaris-dialog-card">
        <DialogHeader :title="t('llm.disconnectExternalAccount')" :close-label="t('common.close')" />
        <q-card-section class="galaris-dialog-body">{{ t('llm.chatGptDisconnectConfirm') }}</q-card-section>
        <q-card-actions align="right" class="galaris-dialog-actions">
          <q-btn v-close-popup :label="t('common.cancel')" />
          <q-btn data-autofocus color="negative" :label="t('llm.disconnectExternalAccount')" @click="disconnect" />
        </q-card-actions>
      </q-card>
    </q-dialog>
  </q-card>
</template>

<script setup lang="ts">
import { computed, onMounted, ref, useTemplateRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { DialogHeader } from '@/core/util'
import service, { type LLMProvider } from '../services/llmProviderService'
import ProviderDeviceDialog from './ProviderDeviceDialog.vue'

const { t } = useI18n()
const connection = ref<LLMProvider | null>(null)
const consent = ref(false)
const error = ref('')
const loading = ref(false), loaded = ref(false), busy = ref(false), confirmDisconnect = ref(false)
const connected = computed(() => Boolean(connection.value?.oauth_connected
  && connection.value.subscription_acknowledged && connection.value.is_active))
const deviceDialog = useTemplateRef('deviceDialog')

async function load(): Promise<void> {
  loading.value = true
  error.value = ''
  try {
    const { data } = await service.getPersonalChatGpt()
    connection.value = data
    consent.value = data?.subscription_acknowledged ?? false
    loaded.value = true
  } catch {
    error.value = t('llm.notify.fetchProvidersError')
  } finally {
    loading.value = false
  }
}

async function connect(): Promise<void> {
  if (!consent.value) return
  busy.value = true
  try {
    await deviceDialog.value?.open(async () => {
      const { data } = await service.configurePersonalChatGpt()
      connection.value = data
      return data.id
    })
  } finally {
    busy.value = false
  }
}

async function disconnect(): Promise<void> {
  if (!connection.value) return
  confirmDisconnect.value = false
  busy.value = true
  error.value = ''
  try {
    await service.disconnectProviderAuthentication(connection.value.id)
    connection.value = { ...connection.value, oauth_connected: false }
    await load()
  } catch {
    error.value = t('llm.notify.providerDisconnectError')
  } finally {
    busy.value = false
  }
}

onMounted(load)
</script>
