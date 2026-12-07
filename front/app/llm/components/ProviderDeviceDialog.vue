<template>
  <q-dialog v-model="visible" @update:model-value="value => { if (!value) close() }">
    <q-card class="galaris-dialog-card" style="width: 540px; max-width: 94vw">
      <DialogHeader :title="delegate ? t('llm.chatGptConnections.loginFor', { user: delegate.label }) : t('llm.connectExternalAccount')"
        :close-label="t('common.close')" :close-popup="false" @close="close" />
      <q-separator />
      <div class="galaris-dialog-body">
        <q-card-section v-if="!challenge" class="column flex-center q-pa-xl">
          <q-spinner color="primary" size="42px" />
          <div class="q-mt-md">{{ t('llm.providerLoginPreparing') }}</div>
        </q-card-section>
        <q-card-section v-else class="text-center q-pa-lg">
          <q-icon name="open_in_browser" color="solaire-iris" size="44px" />
          <div class="text-subtitle1 q-mt-md">
            {{ delegate ? t('llm.chatGptConnections.delegatedLoginHint', { user: delegate.label }) : t('llm.providerDeviceInstructions') }}
          </div>
          <q-btn :href="challenge.verification_uri" target="_blank" rel="noopener noreferrer"
            color="primary" icon-right="open_in_new" :label="t('llm.openOpenAi')" class="q-my-lg" />
          <div class="text-caption text-grey-7">{{ t('llm.providerCodeLabel') }}</div>
          <div class="oauth-code text-h4 text-weight-bold q-my-sm">{{ challenge.user_code }}</div>
          <q-btn color="primary" icon="content_copy" :label="t('llm.copyCode')" @click="copyCode" />
          <div class="row flex-center q-gutter-sm q-mt-lg text-grey-7" role="status">
            <q-spinner-dots color="primary" size="28px" />
            <span>{{ t('llm.providerLoginWaiting') }}</span>
          </div>
        </q-card-section>
      </div>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { onBeforeUnmount, ref } from 'vue'
import { copyToClipboard, useInterval, useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { DialogHeader } from '@/core/util'
import service, { type ProviderDeviceStartResponse } from '../services/llmProviderService'

const emit = defineEmits<{ connected: [id: number] }>()
const { t } = useI18n(), $q = useQuasar()
const { registerInterval, removeInterval } = useInterval()
const visible = ref(false)
const challenge = ref<ProviderDeviceStartResponse | null>(null)
const delegate = ref<{ id: number; label: string } | null>(null)
let generation = 0

function close(): void {
  ++generation
  removeInterval()
  visible.value = false
  challenge.value = null
  delegate.value = null
}

function loginError(error: unknown): void {
  const detail = (error as { response?: { data?: { detail?: string | { message?: string } } } })?.response?.data?.detail
  $q.notify({ type: 'negative', message: (typeof detail === 'string' ? detail : detail?.message) || t('llm.notify.providerLoginError') })
}

async function open(prepare: () => Promise<number | null>, owner?: { id: number; label: string }): Promise<void> {
  close()
  const current = generation
  delegate.value = owner ?? null
  visible.value = true
  try {
    const id = await prepare()
    if (current !== generation) return
    if (id === null) throw new Error(t('llm.notify.providerLoginError'))
    const { data } = await service.startProviderDeviceLogin(id, owner?.id)
    if (current !== generation) return
    challenge.value = data
    const expires = Date.now() + data.expires_in * 1000
    let polling = false
    registerInterval(() => {
      if (current !== generation || polling) return
      if (Date.now() >= expires) {
        close()
        $q.notify({ type: 'warning', message: t('llm.notify.providerLoginExpired') })
        return
      }
      polling = true
      void service.pollProviderDeviceLogin(id, {
        device_auth_id: data.device_auth_id, user_code: data.user_code,
        ...(owner ? { on_behalf_of: owner.id } : {}),
      }).then(({ data: result }) => {
        if (current !== generation || result.status !== 'connected') return
        close()
        emit('connected', id)
        $q.notify({ type: 'positive', message: t('llm.notify.providerConnected') })
      }).catch(error => {
        if (current !== generation) return
        close()
        loginError(error)
      }).finally(() => { polling = false })
    }, Math.max(1000, data.interval * 1000))
  } catch (error) {
    if (current !== generation) return
    close()
    loginError(error)
  }
}

async function copyCode(): Promise<void> {
  if (!challenge.value) return
  await copyToClipboard(challenge.value.user_code)
  $q.notify({ type: 'positive', message: t('llm.notify.codeCopied') })
}

defineExpose({ open, close })
onBeforeUnmount(close)
</script>

<style scoped>
.oauth-code {
  font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
  letter-spacing: 0.14em;
}
</style>
