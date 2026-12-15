<template>
  <q-card tag="section" flat :bordered="!embedded" :aria-label="t('llm.quota.title')">
    <q-separator v-if="embedded" class="q-mb-xs" />
    <q-card-section :class="embedded ? 'q-pa-none quota-embedded' : 'q-pa-sm'">
      <div v-if="!embedded" class="quota-header">
        <div class="quota-heading">
          <div class="text-weight-medium">{{ t('llm.quota.title') }}</div>
          <time v-if="quota" :datetime="quota.checked_at" class="text-caption">
            {{ t('llm.quota.checked', { date: formatDate(quota.checked_at) }) }}
          </time>
        </div>
        <q-btn
          flat round dense icon="refresh" :loading="loading"
          :aria-label="t('llm.quota.refresh')" @click="load"
        >
          <q-tooltip>{{ t('llm.quota.refresh') }}</q-tooltip>
        </q-btn>
      </div>
      <div v-else-if="!usageWindows.length" class="text-weight-medium">{{ t('llm.quota.title') }}</div>
      <div v-if="loading" class="text-caption" role="status">{{ t('llm.quota.loading') }}</div>
      <div v-else-if="failed" class="text-caption" role="alert">
        {{ t(loginRequired ? 'llm.quota.loginRequired' : embedded ? 'llm.quota.chatGptUnavailable' : 'llm.quota.unavailable') }}
        <div v-if="unavailableHint" class="text-caption q-mt-xs">{{ unavailableHint }}</div>
      </div>
      <template v-else-if="quota">
        <div v-if="quota.scope === 'api_key'" class="text-caption q-mb-xs">{{ t('llm.quota.apiKey') }}</div>
        <div v-if="!quota.windows.length" class="text-caption">{{ t('llm.quota.empty') }}</div>
        <div v-else class="quota-data">
          <div v-if="usageWindows.length" class="quota-windows">
            <div v-for="(window, index) in usageWindows" :key="`${window.name}:${window.unit}`" class="quota-window">
              <div class="quota-line text-caption">
                <span class="text-weight-medium">
                  <span v-if="embedded && index === 0" class="q-mr-sm">{{ t('llm.quota.title') }}</span>
                  {{ windowLabel(window) }}
                </span>
                <span v-if="window.used_percent != null" class="text-weight-medium">
                  {{ t('llm.quota.used', { percent: formatNumber(window.used_percent) }) }}
                </span>
              </div>
              <q-linear-progress
                v-if="window.used_percent != null"
                rounded size="4px" :value="Math.min(1, Math.max(0, window.used_percent / 100))"
                :style="{ color: quotaColor(window.used_percent) }"
                :aria-label="windowLabel(window)"
              />
              <div v-if="window.used != null || window.limit != null || window.remaining != null" class="quota-amounts text-caption">
                <span v-if="window.used != null">{{ t('llm.quota.amountUsed', { amount: formatAmount(window.used, window.unit) }) }}</span>
                <span v-if="window.limit != null">{{ t('llm.quota.amountLimit', { amount: formatAmount(window.limit, window.unit) }) }}</span>
                <span v-if="window.remaining != null" class="text-weight-medium">
                  {{ t('llm.quota.amountRemaining', { amount: formatAmount(window.remaining, window.unit) }) }}
                </span>
              </div>
              <time v-if="window.resets_at && !footerReset" :datetime="window.resets_at" class="text-caption">
                {{ t('llm.quota.resets', { date: formatDate(window.resets_at) }) }}
              </time>
            </div>
          </div>
          <div v-if="balances.length" class="quota-balances" :class="{ 'quota-balances--compact': embedded }">
            <div v-for="balance in balances" :key="`${balance.name}:${balance.unit}`"
              class="quota-balance quota-line text-caption rounded-borders bg-solaire-gray-light">
              <span v-if="embedded" class="text-weight-medium">{{ formatAmount(balance.remaining, balance.unit) }}</span>
              <template v-else>
                <span>{{ windowLabel(balance) }}</span>
                <span class="text-weight-medium">{{ t('llm.quota.amountRemaining', { amount: formatAmount(balance.remaining, balance.unit) }) }}</span>
              </template>
            </div>
          </div>
        </div>
      </template>
      <div v-if="embedded && quota" class="quota-footer text-caption">
        <time v-if="footerReset" :datetime="footerReset">
          {{ t('llm.quota.resets', { date: formatDate(footerReset) }) }}
        </time>
        <time :datetime="quota.checked_at">
          {{ t('llm.quota.checked', { date: formatDate(quota.checked_at) }) }}
        </time>
      </div>
      <div v-if="embedded" class="quota-actions">
        <q-btn flat round dense size="12px" icon="refresh" :loading="loading"
          :aria-label="t('llm.quota.refresh')" @click="load">
          <q-tooltip>{{ t('llm.quota.refresh') }}</q-tooltip>
        </q-btn>
        <slot />
      </div>
    </q-card-section>
  </q-card>
</template>

<script setup lang="ts">
import { computed, onActivated, onBeforeUnmount, onDeactivated, onMounted, ref, watch } from 'vue'
import { requiresExternalLogin } from '@/core/api'
import { useInterval } from 'quasar'
import { useI18n } from 'vue-i18n'
import { formatDollars, solaireCss } from '@/core/util/facade'
import llmProviderService, { type ProviderQuota, type ProviderQuotaWindow } from '../services/llmProviderService'

const props = defineProps<{ providerId: number; refreshKey?: string | null; unavailableHint?: string; embedded?: boolean }>()
const { t, locale } = useI18n()
const quota = ref<ProviderQuota | null>(null)
const loading = ref(false)
const emit = defineEmits<{ 'login-required': [] }>()
const loginRequired = ref(false)
const failed = ref(false)
const balances = computed(() => (quota.value?.windows ?? []).filter(isBalance))
const usageWindows = computed(() => (quota.value?.windows ?? []).filter(window => !isBalance(window)))
const footerReset = computed(() => props.embedded && usageWindows.value.length === 1
  ? usageWindows.value[0]?.resets_at : null)
const { registerInterval, removeInterval } = useInterval()
let request: AbortController | undefined

function isBalance(window: ProviderQuotaWindow): window is ProviderQuotaWindow & { remaining: number } {
  return window.remaining != null && window.used_percent == null && window.used == null
    && window.limit == null && !window.resets_at
}

function startAutoRefresh(): void {
  registerInterval(() => {
    if (!loading.value) void load()
  }, 5 * 60 * 1000)
}

async function load(): Promise<void> {
  request?.abort()
  const current = new AbortController()
  request = current
  quota.value = null
  failed.value = false
  loginRequired.value = false
  loading.value = true
  try {
    const { data } = await llmProviderService.getProviderQuota(props.providerId, current.signal)
    if (!current.signal.aborted) quota.value = data
  } catch (error) {
    if (current.signal.aborted) return
    failed.value = true
    loginRequired.value = requiresExternalLogin(error)
    if (loginRequired.value) emit('login-required')
  } finally {
    if (!current.signal.aborted) loading.value = false
  }
}

function formatNumber(value: number): string {
  return new Intl.NumberFormat(locale.value, { maximumFractionDigits: 1 }).format(value)
}

function formatDate(value: string): string {
  return new Intl.DateTimeFormat(locale.value, { dateStyle: 'short', timeStyle: 'short' }).format(new Date(value))
}

function formatAmount(value: number, unit: ProviderQuotaWindow['unit']): string {
  if (unit === 'USD') return formatDollars(value, locale.value, { maximumFractionDigits: 4 })
  if (unit === 'CNY') {
    return new Intl.NumberFormat(locale.value, {
      style: 'currency', currency: unit, currencyDisplay: 'code', maximumFractionDigits: 4,
    }).format(value)
  }
  return t('llm.quota.creditAmount', { count: formatNumber(value) })
}

function windowLabel(window: ProviderQuotaWindow): string {
  const seconds = window.window_seconds
  if (!seconds) return t(`llm.quota.${window.name}`)
  if (seconds % 86400 === 0) return t('llm.quota.days', { count: formatNumber(seconds / 86400) })
  if (seconds % 3600 === 0) return t('llm.quota.hours', { count: formatNumber(seconds / 3600) })
  return t('llm.quota.minutes', { count: formatNumber(seconds / 60) })
}

function quotaColor(percent: number): string {
  return percent >= 100 ? solaireCss.red.accent : percent >= 80 ? solaireCss.orange.accent : solaireCss.blue.accent
}

watch(() => [props.providerId, props.refreshKey], load, { immediate: true })
onMounted(startAutoRefresh)
onActivated(startAutoRefresh)
onDeactivated(removeInterval)
onBeforeUnmount(() => request?.abort())
</script>

<style scoped>
.quota-embedded {
  display: flex;
  flex-direction: column;
  gap: 2px;
}

.quota-footer {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 4px;
}

.quota-footer time:last-child {
  margin-inline-start: auto;
}

.quota-actions {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 6px;
  margin-top: 4px;
}

.quota-embedded .quota-windows {
  display: flex;
  flex-wrap: wrap;
}

.quota-embedded .quota-window {
  flex: 1 1 9.5rem;
}

.quota-embedded .quota-window:first-child {
  flex-basis: 16rem;
}

.quota-header {
  display: grid;
  grid-template-columns: minmax(0, 1fr) auto;
  align-items: center;
  gap: 6px;
}

.quota-heading,
.quota-line,
.quota-amounts {
  display: flex;
  flex-wrap: wrap;
  align-items: baseline;
  gap: 0 8px;
}

.quota-heading,
.quota-line {
  justify-content: space-between;
}

.quota-data {
  display: flex;
  flex-wrap: wrap;
  gap: 6px 12px;
}

.quota-balances {
  display: grid;
  flex: 1 1 9rem;
  min-width: 0;
  gap: 6px;
  grid-template-columns: minmax(0, 1fr);
}

.quota-balances--compact {
  flex: 0 1 auto;
  align-items: center;
}

.quota-windows {
  display: grid;
  flex: 3 1 17rem;
  min-width: 0;
  gap: 6px 12px;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 9.5rem), 1fr));
}

.quota-window {
  display: grid;
  align-content: start;
  gap: 3px;
  min-width: 0;
  overflow-wrap: anywhere;
}

.quota-balance,
.quota-window .text-caption {
  line-height: 1.4;
}

.quota-balance {
  align-content: center;
  padding: 5px 8px;
  min-width: 0;
  overflow-wrap: anywhere;
}
</style>
