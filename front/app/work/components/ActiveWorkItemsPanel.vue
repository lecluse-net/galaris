<template>
  <q-card class="recent-work_items-card">
    <q-card-section class="recent-work_items-header">
      <div class="row items-center justify-between">
        <div class="row items-center recent-work_items-title">
          <q-icon name="history" size="sm" class="q-mr-sm" />
          <span class="text-subtitle1">
            {{ $t('executionMonitoring.history', { count: store.recentTotal }) }}
          </span>
        </div>
        <div class="row items-center recent-work_items-filters">
          <q-input
            v-model="searchText"
            :label="$t('work.search')"
            clearable
            debounce="300"
            dense
            outlined
            class="recent-work-search"
          >
            <template #prepend>
              <q-icon name="search" />
            </template>
          </q-input>
          <AgentSelect
            v-model="selectedAgentId"
            scope="catalogue"
            :label="$t('work.agentFilter')"
            clearable
            dense
            outlined
            class="recent-work-agent"
          />
          <TopicSelect
            v-model="selectedTopicId"
            :allow-create="false"
            :label="$t('topic.filter')"
            dense
            outlined
            class="recent-work-topic"
          />
          <ExecutionDateFilters
            v-model:date-from="dateFrom"
            v-model:date-to="dateTo"
            @change="dateRangeChanged"
          />
          <div class="recent-work-actions">
            <slot name="actions" />
          </div>
        </div>
      </div>
      <q-separator class="q-my-sm" />
    </q-card-section>

    <q-card-section class="recent-work_items-content q-pt-none">
      <div v-if="store.recentLoading && store.recentWorkItems.length === 0" class="text-center q-pa-md">
        <q-spinner color="primary" size="2em" />
      </div>

      <div v-else-if="store.recentWorkItems.length === 0" class="text-grey text-caption q-pa-xs">
        {{ $t('work.noWork') }}
      </div>

      <div v-else>
        <div class="active-work_items-header-row">
          <span>{{ $t('work.list.timestamp') }}</span>
          <span>{{ $t('work.list.agent') }}</span>
          <span>{{ $t('work.list.label') }}</span>
          <span>{{ $t('work.list.status') }}</span>
        </div>
        <ActiveWorkNode
          v-for="work in rootWorkItems"
          :key="work.id"
          :work="work"
          :agents="agentsById"
          :topic-titles="topicTitles"
          :children-map="childrenByParent"
          :depth="0"
          @select="$emit('select', $event)"
        />
      </div>
    </q-card-section>

    <q-card-actions
      v-if="store.recentWorkItems.length > 0"
      class="recent-work_items-pagination"
    >
      <div class="recent-work_items-page-size-control">
        <span class="text-caption text-grey-7">{{ $t('work.rowsPerPage') }}</span>
        <q-select
          v-model="selectedPageSize"
          :options="pageSizeOptions"
          dense
          borderless
          emit-value
          map-options
          options-dense
          class="recent-work_items-page-size"
        />
      </div>

      <div class="recent-work_items-pagination-right">
        <span class="recent-work_items-page-summary text-caption text-grey-7">
          {{ $t('work.pageNumberOf', { page: store.recentPage + 1, pages: store.recentPageCount }) }}
        </span>
        <q-btn-group flat class="recent-work_items-page-buttons">
          <q-btn
            flat
            dense
            icon="chevron_left"
            :aria-label="$t('common.previousPage')"
            :disable="store.recentPage === 0 || store.recentLoading"
            @click="store.fetchRecentWorkItems(store.recentPage - 1)"
          />
          <q-btn
            flat
            dense
            icon="chevron_right"
            :aria-label="$t('common.nextPage')"
            :disable="!store.recentHasMore || store.recentLoading"
            @click="store.fetchRecentWorkItems(store.recentPage + 1)"
          />
        </q-btn-group>
      </div>
    </q-card-actions>
  </q-card>
</template>

<script setup lang="ts">
import { onMounted, computed, watch } from 'vue'
import { useWorkStore } from '../stores/workStore'
import { AgentSelect, useAgentChoices } from '@/app/agent'
import { ExecutionDateFilters } from '@/core/util'
import ActiveWorkNode from './ActiveWorkNode.vue'
import type { Work } from '../types'
import { useTopicRefs } from '@/app/topic/facade'
import { TopicSelect } from '@/app/topic'

defineEmits<{ select: [workId: string] }>()

const store = useWorkStore()
const agentStore = useAgentChoices()
const agentsById = computed(() => Object.fromEntries(agentStore.agents.map(agent => [agent.id, agent])))
const { titles: topicTitles, resolveTopicRefs } = useTopicRefs()

watch(
  () => store.recentWorkItems.map(work => work.topic_id),
  ids => { void resolveTopicRefs(ids) },
  { immediate: true },
)

function displayedAt(work: Work): number {
  const messageSeconds = Number(work.data?.time)
  if (Number.isFinite(messageSeconds) && messageSeconds > 0) {
    return messageSeconds * 1000
  }
  const timestamp = Date.parse(work.created_at ?? '')
  return Number.isFinite(timestamp) ? timestamp : 0
}

function compareByDisplayedDate(left: Work, right: Work, direction: 1 | -1): number {
  const dateOrder = (displayedAt(left) - displayedAt(right)) * direction
  if (dateOrder !== 0) return dateOrder
  return left.id.localeCompare(right.id) * direction
}

// Build the best-effort tree from the loaded page, grouping children by parent and
// rendering as roots only work_items without a loaded parent. This keeps orphaned
// children visible when their parent is outside the current page.
const childrenByParent = computed(() => {
  const map = new Map<string, Work[]>()
  for (const t of store.recentWorkItems) {
    if (t.parent_id) {
      const arr = map.get(t.parent_id)
      if (arr) arr.push(t)
      else map.set(t.parent_id, [t])
    }
  }
  // Child work items are read chronologically, from the oldest to the newest.
  for (const children of map.values()) {
    children.sort((left, right) => compareByDisplayedDate(left, right, 1))
  }
  return map
})
const rootWorkItems = computed(() => {
  return buildRootWorkItems(store.recentWorkItems)
})


function buildRootWorkItems(work_items: Work[]): Work[] {
  const ids = new Set(work_items.map(work => work.id))
  return work_items
    .filter(work => !work.parent_id || !ids.has(work.parent_id))
    .sort((left, right) => compareByDisplayedDate(left, right, -1))
}

const pageSizeOptions = computed(() =>
  store.recentPageSizeOptions.map(size => ({
    label: String(size),
    value: size
  }))
)

const searchText = computed<string>({
  get: () => store.recentSearchQuery,
  set: (val) => store.setRecentSearchQuery(val || '')
})

const selectedPageSize = computed<number>({
  get: () => store.recentPageSize,
  set: (val) => store.setRecentPageSize(Number(val))
})

const selectedAgentId = computed<number | null>({
  get: () => store.selectedAgentFilter,
  set: (val) => {
    store.selectedAgentFilter = val
    void store.fetchRecentWorkItems(0)
  }
})

const selectedTopicId = computed<string | null>({
  get: () => store.recentTopicFilter,
  set: value => store.setRecentTopicFilter(value),
})

const dateFrom = computed<string | null>({
  get: () => store.recentDateFrom,
  set: value => { store.recentDateFrom = value },
})

const dateTo = computed<string | null>({
  get: () => store.recentDateTo,
  set: value => { store.recentDateTo = value },
})

function dateRangeChanged(): void {
  void store.fetchRecentWorkItems(0)
}

onMounted(async () => {
  void store.fetchRecentWorkItems(0)
  try { await agentStore.fetchAgents() }
  catch (error) { console.error('Could not load managed agent labels:', error) }
})
</script>

<style scoped>
.recent-work_items-card {
  width: 100%;
}

.recent-work_items-header {
  padding-bottom: 0;
}

.recent-work_items-header > .row {
  gap: 12px;
}

.recent-work_items-filters {
  display: flex;
  flex: 1 1 auto;
  flex-wrap: nowrap;
  justify-content: flex-end;
  gap: 8px;
  min-width: 0;
}

.recent-work-search {
  flex: 0 1 220px;
  width: 220px;
  min-width: 140px;
  max-width: 220px;
}

.recent-work-agent {
  flex: 0 1 180px;
  width: 180px;
  min-width: 130px;
  max-width: 180px;
}

.recent-work-topic {
  flex: 0 1 220px;
  width: 220px;
  min-width: 150px;
  max-width: 220px;
}

.recent-work-actions {
  display: flex;
  flex: 0 0 auto;
  align-items: center;
  margin-left: auto;
}

@media (max-width: 1023px) {
  .recent-work_items-header > .row {
    flex-wrap: wrap;
  }

  .recent-work_items-title,
  .recent-work_items-filters {
    width: 100%;
  }

  .recent-work_items-filters {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .recent-work-search,
  .recent-work-agent,
  .recent-work-topic {
    width: 100%;
    min-width: 0;
    max-width: none;
  }

  .recent-work-search,
  .recent-work_items-filters :deep(.execution-date-filters),
  .recent-work-actions {
    grid-column: 1 / -1;
  }

  .recent-work-actions {
    justify-content: flex-end;
    margin-left: 0;
  }
}

.recent-work_items-pagination {
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  min-height: 52px;
  padding: 6px 12px;
  border-top: 1px solid #f0f0f0;
}

.recent-work_items-page-size-control,
.recent-work_items-pagination-right {
  display: flex;
  align-items: center;
}

.recent-work_items-page-size-control {
  gap: 8px;
}

.recent-work_items-page-size {
  min-width: 64px;
}

.recent-work_items-pagination-right {
  gap: 12px;
}

.recent-work_items-page-summary {
  white-space: nowrap;
}

.recent-work_items-page-buttons {
  border: 1px solid #e5e7eb;
  border-radius: 4px;
}

body.body--dark .recent-work_items-page-buttons {
  border-color: #3a3f47;
}

body.body--dark .active-work_items-header-row {
  color: #98a2b8;
}

.active-work_items-header-row {
  display: grid;
  grid-template-columns: 168px minmax(140px, 0.55fr) minmax(260px, 1.45fr) 92px;
  gap: 12px;
  align-items: center;
  padding: 0 12px 6px 42px;
  color: #667085;
  font-size: 11px;
  font-weight: 600;
  text-transform: uppercase;
}

@media (max-width: 1023px) {
  .recent-work_items-pagination {
    flex-wrap: wrap;
    justify-content: center;
  }

  .recent-work_items-pagination-right {
    flex-wrap: wrap;
    justify-content: center;
  }

  .active-work_items-header-row {
    display: none;
  }
}

@media (max-width: 599px) {
  .recent-work_items-filters {
    grid-template-columns: minmax(0, 1fr);
  }

  .recent-work-search,
  .recent-work_items-filters :deep(.execution-date-filters),
  .recent-work-actions {
    grid-column: auto;
  }

  .recent-work-actions,
  .recent-work-actions :deep(.q-btn) {
    width: 100%;
  }

  .recent-work_items-content {
    padding-right: 8px;
    padding-left: 8px;
  }

  .recent-work_items-pagination {
    gap: 8px;
    padding: 8px;
  }
}
</style>
