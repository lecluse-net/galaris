<template>
  <section class="event-panel" :aria-label="label('title')" :aria-busy="busy">
    <div class="row items-center q-gutter-sm q-mb-md">
      <q-btn color="primary" icon="refresh" :label="label('reload')" :loading="busy" @click="load()" />
      <template v-if="catalog">
        <StatusBadge :tone="catalog.propagation.state === 'active' ? 'success' : 'warning'"
          :label="label('propagation.' + catalog.propagation.state)" />
        <span>{{ t('dream.events.revision', { number: catalog.registry.revision, count: catalog.propagation.instances ?? 0 }) }}</span>
        <span v-if="!editable">{{ label('readOnly') }}</span>
      </template>
    </div>
    <q-banner v-if="error" rounded role="alert" class="text-negative q-mb-md">{{ label(error) }}</q-banner>
    <template v-if="catalog">
      <div class="row q-col-gutter-md">
        <div class="col-12 col-md-4" v-if="!editor || !$q.screen.lt.md">
          <q-input v-model="search" :disable="!!editor" outlined dense :label="t('dream.events.find', { count: catalog.types.length + unavailable.length })" clearable>
            <template #prepend><q-icon name="search" /></template>
          </q-input>
          <q-toggle v-model="configured" :disable="!!editor" :label="label('configured')" />
          <q-list bordered separator class="event-list rounded-borders">
            <q-item v-for="item in filtered" :key="item.event" clickable :active="selected === item.event"
              :disable="busy || !!editor" @click="selected = item.event">
              <q-item-section>
                <q-item-label>{{ item.event }}</q-item-label>
                <q-item-label caption>{{ item.sources.join(', ') }}</q-item-label>
              </q-item-section>
              <q-item-section side>
                <q-badge v-if="item.count" color="primary" :label="item.count" />
              </q-item-section>
            </q-item>
            <q-item v-if="!filtered.length"><q-item-section>{{ label('empty') }}</q-item-section></q-item>
          </q-list>
          <q-expansion-item v-if="!configured && unavailableMatches.length" class="q-mt-sm"
            :label="t('dream.events.unavailable', { count: unavailableMatches.length })"
            icon="info" v-model="showUnavailable">
            <q-list v-if="showUnavailable" bordered separator class="event-list rounded-borders">
              <q-item v-for="item in unavailableMatches" :key="item.event">
                <q-item-section>
                  <q-item-label>{{ item.event }}</q-item-label>
                  <q-item-label caption>{{ label('exclusion.' + item.reason) }}</q-item-label>
                </q-item-section>
              </q-item>
            </q-list>
          </q-expansion-item>
        </div>
        <div v-if="current" class="col-12" :class="editor && $q.screen.lt.md ? '' : 'col-md-8'">
          <EventRule v-if="editor && editable" :type="current" :original="editor.original"
            :registry="catalog.registry" :busy="busy" @close="editor = null" @denied="deny"
            @publish="draft => change(() => eventService.publish(draft))" />
          <q-card v-else flat bordered>
            <q-card-section>
              <div class="row items-center q-gutter-sm">
                <div class="text-h6 col">{{ current.event }}</div>
                <q-btn v-if="editable" color="primary" icon="add" :label="label('add')" :disable="busy" @click="editor = {}" />
              </div>
              <div class="text-caption q-my-sm">{{ label('supported') }}</div>
              <div v-for="option in current.options" :key="option.level" class="q-mt-xs">
                <q-badge color="primary" :label="label('priority.' + option.level)" />
                {{ option.actions.map(a => label('action.' + a)).join(' · ') }}
              </div>
              <div v-if="current.required_filters" class="q-mt-sm">{{ label('connection') }}</div>
              <div v-if="current.optional_filters" class="q-mt-sm">{{ label('optional') }}</div>
              <div class="text-caption q-mt-sm">{{ label('directHint') }}</div>
            </q-card-section>
            <q-separator />
            <q-card-section>
              <div class="text-subtitle1 text-weight-medium">{{ label('graph') }}</div>
              <p v-if="!rules.length">{{ label('noRules') }}</p>
              <div v-for="rule in rules" :key="rule.key" class="q-mt-md">
                <div class="row items-center q-gutter-xs">
                  <strong>{{ rule.key }}</strong>
                  <StatusBadge :tone="!rule.enabled ? 'neutral' : rule.observe_only ? 'warning' : 'success'"
                    :label="label(!rule.enabled ? 'paused' : rule.observe_only ? 'observe' : 'enabled')" />
                  <q-space />
                  <q-btn v-if="rule.level !== 'immediate'" flat round dense icon="list_alt" color="primary"
                    :aria-label="label('ruleHistory') + ' ' + rule.key" :disable="busy"
                    @click="trace = { rule_key: rule.key, event_type: rule.event }" />
                  <template v-if="editable">
                    <q-btn flat round dense icon="edit" :aria-label="label('edit') + ' ' + rule.key" :disable="busy" @click="editor = { original: rule }" />
                    <q-btn flat round dense :icon="rule.enabled ? 'pause' : 'play_arrow'" :disable="busy"
                      :aria-label="label(rule.enabled ? 'pause' : 'resume') + ' ' + rule.key" @click="toggle(rule)" />
                    <q-btn flat round dense icon="delete" color="negative" :aria-label="label('remove') + ' ' + rule.key" :disable="busy" @click="remove(rule)" />
                  </template>
                </div>
                <div class="flow q-mt-sm">
                  <div>{{ rule.source ?? label('allSources') }}
                    <div v-if="rule.connection_id">{{ t('dream.events.account', { id: rule.connection_id }) }}</div>
                  </div>
                  <q-icon name="arrow_forward" color="primary" />
                  <q-chip square color="primary" text-color="white">{{ label('priority.' + rule.level) }}</q-chip>
                  <q-icon name="arrow_forward" color="primary" />
                  <div>
                    <div v-for="action in rule.actions" :key="action" class="branch q-pl-sm q-my-xs">
                      {{ label('action.' + action) }}
                      <span v-if="rule.enabled && rule.observe_only">
                        {{ t('dream.events.matches', { count: observed(rule, action) }) }}
                      </span>
                      <div class="text-caption">{{ label('identity.' + action) }}</div>
                    </div>
                  </div>
                </div>
              </div>
            </q-card-section>
          </q-card>
        </div>
      </div>
      <EventHistory v-if="history" :history="history" :direct="catalog.direct" :editable="editable"
        :busy="busy || !!editor" @page="load" @retry="retry" @denied="deny" @receipt="emit('receipt', $event)"
        @trace="trace = $event" />
      <EventTrace v-if="trace" :scope="trace" :editable="editable" :busy="busy" :error="error"
        @close="trace = null" @denied="deny" @retry="retry" />
    </template>
  </section>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { StatusBadge, showConfirmationDialog } from '@/core/util'
import { sessionGeneration } from '@/core/api'
import { eventService, type Catalog, type History, type Rule, type TraceScope } from '../services/eventService'
import EventRule from './EventRule.vue'
import EventHistory from './EventHistory.vue'
import EventTrace from './EventTrace.vue'

const { editable } = defineProps<{ editable: boolean }>()
const emit = defineEmits<{ receipt: [id: string] }>()
const { t } = useI18n()
const label = (name: string) => t('dream.events.' + name)
const catalog = shallowRef<Catalog>()
const history = shallowRef<History>()
const trace = shallowRef<TraceScope | null>(null)
const search = ref('')
const configured = ref(false)
const showUnavailable = ref(false)
const selected = ref('')
const busy = ref(false)
const error = ref('')
const editor = ref<{ original?: Rule } | null>(null)
const generation = sessionGeneration()
let mounted = true
onBeforeUnmount(() => { mounted = false })
watch(() => editable, () => { editor.value = null })
const current = computed(() => catalog.value?.types.find(item => item.event === selected.value))
const rules = computed(() => catalog.value?.registry.rules.filter(r => r.event === selected.value) ?? [])
const query = computed(() => search.value?.trim().toLowerCase() || '')
const unavailable = computed(() => Object.entries(catalog.value?.unavailable ?? {})
  .flatMap(([reason, names]) => names.map(event => ({ event, reason })))
  .sort((a, b) => a.event.localeCompare(b.event)))
const unavailableMatches = computed(() => unavailable.value.filter(item => item.event.includes(query.value)))
const filtered = computed(() => {
  const entries = catalog.value?.registry.rules ?? []
  return (catalog.value?.types ?? []).flatMap(item => {
    const matches = entries.filter(r => r.event === item.event)
    if (configured.value && !matches.length) return []
    if (![item.event, ...item.sources, ...matches.map(r => r.key)].some(s => s.toLowerCase().includes(query.value))) return []
    return [{ ...item, count: matches.length }]
  }).sort((a, b) => b.count - a.count || a.event.localeCompare(b.event))
})
watch(filtered, items => {
  if (!editor.value && !items.some(i => i.event === selected.value)) selected.value = items[0]?.event ?? ''
})
function observed(rule: Rule, action: string) {
  return catalog.value?.observations.find(o => o.rule === rule.key && o.action === action)?.count ?? 0
}
function deny() {
  trace.value = null
  catalog.value = undefined
  history.value = undefined
  editor.value = null
  error.value = 'denied'
}
async function load(page = 1, size = history.value?.page_size ?? 50) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  try {
    const [snapshot, deliveries] = await Promise.all([eventService.catalog(), eventService.history(page, size)])
    if (!mounted || generation !== sessionGeneration()) return deny()
    catalog.value = snapshot
    history.value = deliveries
    editor.value = null
  } catch (e) {
    if (eventService.denied(e)) deny()
    else error.value = 'failure'
  } finally { busy.value = false }
}
async function change(run: () => Promise<unknown>, kind: 'publication' | 'retry' = 'publication') {
  if (!mounted || !editable || busy.value || !catalog.value || generation !== sessionGeneration()) return
  busy.value = true
  error.value = ''
  try {
    await run()
  } catch (e) {
    if (eventService.denied(e) || generation !== sessionGeneration()) deny()
    else error.value = eventService.conflict(e) ? 'conflict' : 'failure'
    return
  } finally { busy.value = false }
  if (!mounted || generation !== sessionGeneration()) return deny()
  // Keep the diagnostics dialog mounted when a retry originated there.
  trace.value = null
  editor.value = null
  if (kind === 'publication') catalog.value = undefined
  await load(history.value?.page)
  if (error.value === 'failure') {
    // The write was acknowledged. A failed follow-up read must not invite a second write.
    history.value = undefined
    error.value = 'saved'
  }
}
function toggle(rule: Rule) {
  const revision = catalog.value!.registry.revision
  void change(() => eventService.toggle(rule, revision))
}
function remove(rule: Rule) {
  const { revision, rules } = catalog.value!.registry
  showConfirmationDialog({ title: label('remove'), message: t('dream.events.removeHint', { key: rule.key }),
    cancel: true, ok: { label: label('remove'), color: 'negative' } })
    .onOk(() => change(() => eventService.publish({ revision, rules: rules.filter(r => r.key !== rule.key) })))
}
function retry(id: string) {
  void change(() => eventService.retry(id), 'retry')
}
onMounted(() => load())
</script>

<style scoped>
.event-panel { overflow-wrap: anywhere; }
.event-list { max-height: 48vh; overflow-y: auto; }
.flow { display: grid; grid-template-columns: minmax(0, 1fr) auto auto auto minmax(0, 2fr); align-items: center; gap: 8px; }
.branch { border-inline-start: 3px solid var(--solaire-blue-accent); }
@media (max-width: 700px) {
  .flow { grid-template-columns: 1fr; justify-items: start; gap: 2px; }
  .flow > .q-icon { transform: rotate(90deg); }
  .event-list { max-height: 25vh; }
}
</style>
