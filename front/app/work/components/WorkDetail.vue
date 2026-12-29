<template>
    <q-card v-if="work" class="work-detail" flat bordered>
        <!-- Header -->
        <q-card-section :class="getHeaderBgClass(getWorkDisplayStatus(work))">
            <div class="row items-center">
                <!-- Suspension takes visual precedence over the stored resume phase. -->
                <q-spinner
                    v-if="working"
                    :color="getWorkOperationalColor(work)"
                    size="md"
                    class="q-mr-sm"
                />
                <q-icon
                    v-else
                    :name="getWorkOperationalIcon(work)"
                    :color="getWorkOperationalColor(work)"
                    size="md"
                    class="q-mr-sm"
                />
                <div class="col">
                    <!-- First row: title and badges. -->
                    <div class="row items-center justify-between work-header-row">
                        <div class="row items-center q-gutter-x-sm">
                            <span>{{ work.label }}</span>
                            <div v-if="work.agent_id != null" class="work-header-agent">
                                <AgentAvatar :agent-id="work.agent_id" :name="assignedAgentName"
                                    :has-avatar="currentWorkAgent?.has_avatar" :updated-at="currentWorkAgent?.updated_at"
                                    size="24px" color="white" text-color="grey-7">
                                    <template #fallback><q-icon name="person" size="16px" /></template>
                                </AgentAvatar>
                                <span class="work-header-agent-name">{{ assignedAgentName }}</span>
                                <q-tooltip>{{ $t('work.detail.assignedAgent') }}</q-tooltip>
                            </div>
                        </div>
                        <div class="row items-center q-gutter-x-xs">
                            <q-badge v-if="work.ai" color="solaire-violet">AI</q-badge>
                            <StatusBadge
                                v-if="pauseState"
                                :tone="pauseState.tone"
                                :label="$t(pauseState.labelKey)"
                                :icon="pauseState.icon"
                            />
                            <q-badge v-if="childWorkEffort" :color="getEffortColor(childWorkEffort)" text-color="white">
                                {{ $t(`work.dispatch.effortLevels.${childWorkEffort}`) }}
                            </q-badge>
                            <StatusBadge
                                :tone="getWorkStatusTone(getWorkDisplayStatus(work))"
                                :label="t(`work.status.${getWorkDisplayStatus(work)}`)"
                            />
                        </div>
                    </div>
                    <!-- Second row: work UUID, timestamps, and actions. -->
                    <div class="row items-center justify-between q-mt-xs work-header-row">
                        <div class="row items-center q-gutter-x-sm">
                            <div class="text-caption text-grey cursor-pointer work-id" @click="copyWorkIdToClipboard" :title="$t('work.detail.copyIdTitle')">
                                {{ work.id }}
                            </div>
                            <q-separator vertical size="1px" color="grey-5" />
                            <div class="row items-center text-caption text-grey">
                                <q-icon name="event" size="xs" class="q-mr-xs" />
                                {{ formatDate(work.created_at) }}
                            </div>
                            <q-separator vertical size="1px" color="grey-5" />
                            <div class="row items-center text-caption text-grey">
                                <q-icon name="update" size="xs" class="q-mr-xs" />
                                {{ formatDate(work.updated_at) }}
                            </div>
                        </div>
                        <div class="row justify-end q-gutter-sm">
                            <ResourceReferenceMenu :uri="`galaris://work/${work.id}`" :title="work.label" target=".work-detail" />
                            <component
                                :is="workDiagnostics?.component"
                                v-if="canEditLab"
                                :work-id="work.id"
                                :work-label="work.label"
                                :has-dispatcher="Boolean(work.dispatch_result)"
                                :has-planner="Boolean(work.plan)"
                                :has-executor="Boolean(work.execution_result)"
                            />
                            <q-btn size="sm" color="secondary" icon="content_copy" :label="$t('work.detail.jsonExport')" @click="copyJsonToClipboard">
                                <q-tooltip>{{ $t('work.detail.copyJsonTooltip') }}</q-tooltip>
                            </q-btn>
                            <q-btn v-if="canEdit && canRun" size="sm" color="solaire-green" icon="play_arrow" :label="$t('work.detail.run')"
                                @click="onRun" :loading="running">
                                <q-tooltip>{{ $t('work.detail.runTooltip') }}</q-tooltip>
                            </q-btn>
                            <q-btn v-if="canEdit && canPause" size="sm" color="solaire-orange" icon="pause" :label="$t('work.detail.pause')"
                                @click="onPause" :loading="pausing">
                                <q-tooltip>{{ $t('work.detail.pauseTooltip') }}</q-tooltip>
                            </q-btn>
                            <q-btn v-if="canEdit && canResume" size="sm" color="positive" icon="play_arrow" :label="$t('work.detail.resume')"
                                @click="onResume" :loading="pausing">
                                <q-tooltip>{{ $t('work.detail.resumeTooltip') }}</q-tooltip>
                            </q-btn>
                            <!-- eslint-disable-next-line galaris/ui-conventions -- Restore the outlined force-termination action. -->
                            <q-btn v-if="canEdit && canForceTerminate" size="sm" color="negative" outline icon="cancel"
                                :label="$t('work.detail.forceTerminate')" @click="confirmForceTerminate" :loading="forceTerminating">
                                <q-tooltip>{{ $t('work.detail.forceTerminateTooltip') }}</q-tooltip>
                            </q-btn>
                            <q-btn v-if="canEdit && canRetry" size="sm" color="primary" icon="replay"
                                :label="$t(isDeliveryRecoveryReady ? 'work.detail.retryDelivery' : 'work.detail.retry')"
                                @click="onRetry" :loading="retrying">
                                <q-tooltip>{{ $t(isDeliveryRecoveryReady ? 'work.detail.retryDeliveryTooltip' : 'work.detail.retryTooltip') }}</q-tooltip>
                            </q-btn>
                            <q-btn v-if="canEdit && terminalStatuses.has(work.status)" size="sm" color="negative" icon="delete" :label="$t('common.delete')" @click="onDelete"
                                :disable="isSystemWork">
                                <q-tooltip v-if="isSystemWork">{{ $t('work.detail.systemCantDelete') }}</q-tooltip>
                                <q-tooltip v-else>{{ $t('work.detail.deleteServicetip') }}</q-tooltip>
                            </q-btn>
                        </div>
                    </div>
                </div>
            </div>
        </q-card-section>

        <q-card-section class="work-overview q-pb-none">
            <TopicAssignmentEditor
                :key="work.id"
                class="work-overview-topic"
                :topic-id="work.topic_id ?? null"
                :editable="canEdit"
                :saving="topicSaving"
                @save="saveTopic"
            />
        </q-card-section>

        <q-card-section>
            <q-banner v-if="missingDispatcher || usedStandardModel" rounded role="alert" class="work-model-warning q-mb-md">
                <template #avatar><q-icon name="warning_amber" /></template>
                <div v-if="missingDispatcher">{{ t('work.detail.missingDispatcher') }}</div>
                <div v-if="usedStandardModel">{{ t('work.detail.usedStandardModel') }}</div>
                <div>{{ t('work.detail.checkModelProfile') }}</div>
            </q-banner>
            <q-banner v-if="mailProfileRouting" rounded role="alert" class="work-mail-profile q-mb-md">
                <template #avatar><q-icon name="warning_amber" /></template>
                <div class="text-h6">{{ t(`work.detail.mailProfile.${mailProfileRouting}.title`) }}</div>
                <div>{{ t(`work.detail.mailProfile.${mailProfileRouting}.description`) }}</div>
            </q-banner>

            <!-- Parent work item link for child_work_items. -->
            <q-banner
                v-if="parentWork"
                dense
                rounded
                class="bg-solaire-blue-light text-primary q-mb-md cursor-pointer"
                @click="onWorkClick(parentWork.id)"
            >
                <template v-slot:avatar>
                    <q-icon name="arrow_upward" color="primary" />
                </template>
                {{ $t('work.detail.parentWork') }} : <strong>{{ parentWork.label }}</strong>
                <template v-slot:action>
                    <!-- eslint-disable-next-line galaris/ui-conventions -- Restore the borderless action in the work item banner. -->
                    <q-btn flat icon="open_in_new" :label="$t('work.detail.openParent')" @click.stop="onWorkClick(parentWork.id)" />
                </template>
            </q-banner>

            <q-card v-if="activeReplyWaits.length" flat bordered class="q-mb-md bg-solaire-blue-light">
                <q-card-section>
                    <div class="row items-start q-col-gutter-md">
                        <div class="col-auto">
                            <q-icon name="forum" color="primary" size="28px" />
                        </div>
                        <div class="col">
                            <div class="text-subtitle2 text-primary q-mb-xs">
                                {{ $t('work.detail.parentWaitTitle') }}
                            </div>
                            <div class="text-body2 q-mb-sm">
                                {{ $t('work.detail.parentWaitDescription') }}
                            </div>
                            <q-list dense bordered separator class="rounded-borders bg-white">
                                <q-item v-for="wait in activeReplyWaits" :key="wait.id">
                                    <q-item-section>
                                        <q-item-label>{{ wait.question || $t('work.detail.parentWaitNoQuestion') }}</q-item-label>
                                        <q-item-label caption>
                                            {{ $t('work.detail.parentWaitPeer', { peer: wait.peer }) }}
                                            <template v-if="wait.deadline">
                                                · {{ $t('work.detail.parentWaitDeadline', { deadline: formatDate(wait.deadline) }) }}
                                            </template>
                                        </q-item-label>
                                    </q-item-section>
                                    <q-item-section side>
                                        <StatusBadge
                                            tone="warning"
                                            :label="$t('work.detail.coordinationAwaitPending')"
                                        />
                                    </q-item-section>
                                </q-item>
                            </q-list>
                        </div>
                    </div>
                </q-card-section>
            </q-card>

            <q-banner
                v-if="isDeliveryRecoveryReady"
                rounded
                class="bg-solaire-yellow-light text-solaire-yellow q-mb-md"
            >
                <template v-slot:avatar>
                    <q-icon name="outbox" color="solaire-yellow" />
                </template>
                {{ $t('work.detail.deliveryPending', { filename: deliveryRecovery?.filename || '' }) }}
                <template v-slot:action>
                    <!-- eslint-disable-next-line galaris/ui-conventions -- Restore the borderless action in the work item banner. -->
                    <q-btn flat
                        v-if="canEdit"
                        color="primary"
                        icon="replay"
                        :label="$t('work.detail.retryDelivery')"
                        :loading="retrying"
                        @click="onRetry"
                    />
                </template>
            </q-banner>

            <q-card v-if="isAwaitCoordinationWork" flat bordered class="q-mb-md bg-solaire-blue-light">
                <q-card-section>
                    <div class="row items-start q-col-gutter-md">
                        <div class="col-auto">
                            <q-icon name="hourglass_top" color="primary" size="28px" />
                        </div>
                        <div class="col">
                            <div class="text-subtitle2 text-primary q-mb-xs">
                                {{ $t('work.detail.coordinationAwaitTitle') }}
                            </div>
                            <div class="text-body2 q-mb-sm">
                                {{ $t('work.detail.coordinationAwaitDescription', { peer: awaitPeerLabel }) }}
                            </div>
                            <div class="row items-center q-gutter-sm">
                                <StatusBadge
                                    v-if="resolvedByWork"
                                    tone="success"
                                    :label="$t('work.detail.coordinationAwaitResolved')"
                                />
                                <StatusBadge
                                    v-else
                                    tone="warning"
                                    :label="$t('work.detail.coordinationAwaitPending')"
                                />
                                <!-- eslint-disable-next-line galaris/ui-conventions -- Restore the borderless action in the work item details. -->
                                <q-btn flat
                                    v-if="resolvedByWork"
                                    color="primary"
                                    icon="open_in_new"
                                    :label="$t('work.detail.openResolvedWork')"
                                    @click="onWorkClick(resolvedByWork.id)"
                                />
                            </div>
                            <div v-if="resolvedByWork" class="text-caption text-grey-8 q-mt-xs">
                                {{ resolvedByWork.label }} · {{ resolvedByWork.id }}
                            </div>
                        </div>
                    </div>
                </q-card-section>
            </q-card>

            <!-- Work requester; the assigned agent is displayed in the header. -->
            <div v-if="requesterVisible" class="q-mb-md">
                <q-card flat bordered>
                    <q-card-section class="q-py-sm">
                        <div class="work-metadata">
                            <div class="work-metadata-item">
                                <AgentAvatar v-if="work.requester_agent_id != null" :agent-id="work.requester_agent_id"
                                    :name="requesterName" :has-avatar="requesterAgent?.has_avatar" :updated-at="requesterAgent?.updated_at"
                                    size="32px" color="grey-3" text-color="grey-7" class="work-metadata-avatar">
                                    <template #fallback><q-icon name="person_add" size="20px" /></template>
                                </AgentAvatar>
                                <q-avatar v-else size="32px" color="grey-3" text-color="grey-7" class="work-metadata-avatar">
                                    <q-icon name="person_add" size="20px" />
                                </q-avatar>
                                <div>
                                    <div class="work-metadata-label">{{ $t('work.detail.requesterAgent') }}</div>
                                    <div class="text-weight-bold">{{ requesterName }}</div>
                                </div>
                            </div>
                        </div>
                    </q-card-section>
                </q-card>
            </div>

            <!-- Canonical work objective. -->
            <div class="row q-col-gutter-md q-mb-md">
                <div class="col-12" :class="{ 'col-md-6': feedbackContent }">
                    <q-card v-if="work.objective" flat bordered class="full-height">
                        <q-card-section class="q-pa-sm">
                            <div class="text-subtitle2 q-mb-sm text-positive">
                                <q-icon name="flag" size="xs" class="q-mr-xs" />
                                {{ $t('work.form.objective') }}
                            </div>
                            <EditorialContent class="text-body2" :content="work.objective" :media-type="work.objective_media_type ?? 'text/markdown'" />
                        </q-card-section>
                    </q-card>
                    <q-banner v-else class="bg-grey-2 text-grey-7 full-height">
                        <template v-slot:avatar>
                            <q-icon name="flag" />
                        </template>
                        {{ $t('work.detail.noObjective') }}
                    </q-banner>
                </div>
                <div v-if="feedbackContent" class="col-12 col-md-6">
                    <q-card flat bordered class="full-height">
                        <q-card-section class="q-pa-sm">
                            <div class="text-subtitle2 q-mb-sm text-deep-orange">
                                <q-icon name="smart_toy" size="xs" class="q-mr-xs" />
                                {{ $t('work.detail.feedback') }}
                            </div>
                            <Markdown class="text-body2" :content="feedbackContent" />
                        </q-card-section>
                    </q-card>
                </div>
            </div>

            <!-- Frozen, auditable context selected before dispatch. -->
            <q-card v-if="contextCapsule" flat bordered class="q-mb-md">
                <q-expansion-item
                    icon="manage_search"
                    :label="$t('work.detail.contextCapsuleTitle')"
                    :caption="$t('work.detail.contextCapsuleCaption', { count: contextCapsule.entries.length })"
                    header-class="text-indigo"
                >
                    <q-separator />
                    <q-card-section class="q-pt-sm">
                        <div class="row items-center q-gutter-sm q-mb-sm">
                            <q-badge color="solaire-iris" outline>
                                {{ $t('work.detail.contextCapsuleContact') }}: {{ contextCapsule.contact_memory_item_id }}
                            </q-badge>
                            <StatusBadge
                                v-if="contextCapsule.truncated"
                                tone="warning"
                                :label="$t('work.detail.contextCapsuleTruncated')"
                            />
                            <span class="text-caption text-grey-7">
                                {{ $t('work.detail.contextCapsuleFrozenAt', { date: formatDate(contextCapsule.created_at) }) }}
                            </span>
                        </div>
                        <q-list v-if="contextCapsule.entries.length" bordered separator class="rounded-borders">
                            <q-item v-for="entry in contextCapsule.entries" :key="entry.key">
                                <q-item-section avatar top>
                                    <q-icon :name="contextKindIcon(entry.kind)" color="solaire-iris" />
                                </q-item-section>
                                <q-item-section>
                                    <q-item-label class="row items-center q-gutter-x-sm">
                                        <span>{{ entry.title || entry.reference }}</span>
                                        <q-badge color="grey-3" text-color="grey-9">
                                            {{ $t(`work.detail.contextKinds.${entry.kind}`) }}
                                        </q-badge>
                                    </q-item-label>
                                    <q-item-label v-if="entry.excerpt" caption class="context-capsule-excerpt q-mt-xs">
                                        {{ entry.excerpt }}
                                    </q-item-label>
                                    <q-item-label caption class="context-capsule-reference q-mt-xs">
                                        {{ entry.reference }}
                                        <template v-if="entry.revision"> · r{{ entry.revision }}</template>
                                        <template v-if="entry.occurred_at"> · {{ formatDate(entry.occurred_at) }}</template>
                                    </q-item-label>
                                    <q-item-label v-if="entry.provenance?.length" caption>
                                        {{ $t('work.detail.contextCapsuleSources') }}: {{ entry.provenance.join(' · ') }}
                                    </q-item-label>
                                </q-item-section>
                            </q-item>
                        </q-list>
                        <q-banner v-else dense class="bg-grey-2 text-grey-7 rounded-borders">
                            {{ $t('work.detail.contextCapsuleEmpty') }}
                        </q-banner>
                    </q-card-section>
                </q-expansion-item>
            </q-card>

            <q-card v-if="childWorkRows.length || childrenState === 'loading' || childrenState === 'error'" flat bordered class="q-mb-md">
                <q-card-section>
                    <div class="text-subtitle2 q-mb-sm text-primary">
                        <q-icon name="account_tree" size="xs" class="q-mr-xs" />
                        {{ $t('work.detail.child_work_items') }}
                        <span v-if="childWorkRows.length" class="text-caption text-grey q-ml-xs">{{ childWorkDoneCount }}/{{ childWorkRows.length }}</span>
                    </div>
                    <PanelState v-if="childrenState === 'error'" state="error" :message="t('work.detail.childWorkLoadError')"
                        :retry-label="t('work.detail.retry')" @retry="loadRelations(work)" />
                    <PanelState v-else-if="childrenState === 'loading' && !childWorkRows.length" state="loading" />
                    <q-list v-if="childWorkRows.length" separator dense>
                        <q-item
                            v-for="row in childWorkRows"
                            :key="row.child?.id ?? row.idx"
                            :clickable="!!row.child"
                            @click="row.child && onWorkClick(row.child.id)"
                        >
                            <q-item-section avatar>
                                <q-icon :name="rowIcon(row)" :color="rowColor(row)" size="20px" />
                            </q-item-section>
                            <q-item-section>
                                <q-item-label>{{ row.label }}</q-item-label>
                                <q-item-label caption lines="2">{{ richTextExcerpt(row.objective ?? '') }}</q-item-label>
                            </q-item-section>
                            <q-item-section side>
                                <div class="row items-center q-gutter-x-sm">
                                    <span v-if="row.child?.cost" class="text-caption text-grey">${{ row.child.cost.toFixed(4) }}</span>
                                    <StatusBadge
                                        v-if="row.child"
                                        :tone="getWorkStatusTone(getWorkDisplayStatus(row.child))"
                                        :label="t(`work.status.${getWorkDisplayStatus(row.child)}`)"
                                    />
                                    <StatusBadge
                                        v-if="row.child && pauseBadge(row.child)"
                                        :tone="pauseBadge(row.child)!.tone"
                                        :label="$t(pauseBadge(row.child)!.labelKey)"
                                        :icon="pauseBadge(row.child)!.icon"
                                    />
                                    <StatusBadge
                                        v-if="!row.child"
                                        tone="neutral"
                                        :label="$t('work.detail.stepPending')"
                                    />
                                    <q-icon v-if="row.child" name="chevron_right" color="grey-6" />
                                </div>
                            </q-item-section>
                        </q-item>
                    </q-list>
                </q-card-section>
            </q-card>

            <q-banner v-if="objectiveBlocker" rounded class="bg-solaire-orange-light q-mt-md">
                <template #avatar><q-icon name="warning_amber" color="solaire-orange" /></template>
                <div class="work-objective-blocker">{{ objectiveBlocker }}</div>
                <div v-if="objectiveNextAction" class="q-mt-xs">{{ t('work.detail.objectiveNextAction', { action: objectiveNextAction }) }}</div>
            </q-banner>

            <!-- Dispatch Block (Expandable) -->
            <DispatchResultComponent
                v-if="executionExpected"
                :dispatch-result="work.dispatch_result || null"
            />

            <!-- Expandable planner block between dispatch and execution. -->
            <PlannerResultComponent
                v-if="executionExpected"
                :plan="work.plan || null"
                :status="getWorkDisplayStatus(work)"
                :completed-steps="work.outcome === 'BLOCKED' ? planDoneCount : undefined"
                :planning="work.status === 'PLAN' && working"
            />


            <!-- Expandable execution trace, visible from EXEC start with live feedback. -->
            <ExecutionResultComponent
                :execution-result="executionResultForDisplay"
                :work-outcome="work.outcome"
                :running="work.status === 'EXEC' && working"
                :suspended="!terminalStatuses.has(work.status) && (work.paused || ['PAUSED', 'WAITING'].includes(activitySnapshots[work.id]?.operational.operational_state ?? ''))"
                :feedback="work.feedback || null"
                :work-id="work.id"
                :agent-id="work.agent_id"
            >
                <template #detailed-state>
                    <q-card tag="section" flat bordered class="work-overview-block q-pa-sm" :aria-label="$t('work.detail.detailedState')">
                        <h3 class="text-subtitle2 q-mt-none q-mb-sm text-primary">
                            <q-icon name="monitor_heart" size="xs" class="q-mr-xs" />
                            {{ $t('work.detail.detailedState') }}
                        </h3>
                        <WorkActivitySummary
                            :activity="activitySnapshots[work.id]"
                            :outcome="work.outcome"
                            :unavailable="activityUnavailable"
                            :show-last-activity="false"
                            show-provenance
                        />
                    </q-card>
                </template>
            </ExecutionResultComponent>

        </q-card-section>
    </q-card>

    <!-- Loading state -->
    <q-card v-else-if="loading" class="work-detail flex flex-center" flat bordered>
        <q-card-section>
            <q-spinner color="primary" size="3em" />
            <div class="text-grey q-mt-sm">{{ $t('work.detail.loading') }}</div>
        </q-card-section>
    </q-card>

    <!-- Empty state -->
    <div v-else class="flex flex-center q-pa-xl text-grey">
        <q-icon name="psychology" size="64px" class="q-mb-md" />
        <div class="text-h6">{{ $t('work.detail.selectWork') }}</div>
        <div class="text-caption">{{ $t('work.detail.selectWorkHint') }}</div>
    </div>
</template>

<script setup lang="ts">
import { ResourceReferenceMenu, showConfirmationDialog } from '@/core/util'
import { EditorialContent, richTextExcerpt } from '@/core/util'
import { computed, ref, watch } from 'vue'
import { useInterval, useQuasar } from 'quasar'
import { isAxiosError } from 'axios'
import type { AIResult, Work, WorkChildSummary, WorkContextCapsule, WorkContextKind, WorkFull } from '../types'
import { workModelError, workService } from '../services/workService'
import {
  getWorkDisplayStatus,
  canRetryWork,
  getWorkStatusIcon,
  getWorkStatusColor,
  getWorkOperationalColor,
  getWorkOperationalIcon,
  getWorkStatusTone,
  isManuallyPaused,
  pauseBadge,
  shouldAnimateWorkStatus
} from '../services/workStatusService'
import { usePrivilegeStore } from '@/core/authorize'
import { privileges } from '@/core/authorize'
import { useWorkStore } from '../stores/workStore'
import { useAgentStore } from '@/app/agent/facade'
import { AgentAvatar } from '@/app/agent'
import { agentService, type Agent } from '@/app/agent/facade'
import { authService, type User } from '@/core/user/facade'
import { useI18n } from 'vue-i18n'
import { apiErrorDetail } from '@/core/api'
import { PanelState, StatusBadge } from '@/core/util'

import DispatchResultComponent from './DispatchResult.vue'
import PlannerResultComponent from './PlannerResult.vue'
import ExecutionResultComponent from './ExecutionResult.vue'
import { Markdown } from '@/core/util'
import { workDiagnostics } from '../diagnostics'
import { TopicAssignmentEditor } from '@/app/topic'
import { mergeWorkSnapshot } from '../workSnapshot'
import { useWorkActivity } from '../useWorkActivity'
import WorkActivitySummary from './WorkActivitySummary.vue'

const $q = useQuasar()
const { registerInterval } = useInterval()
const { t, locale } = useI18n()

// Work store
const workStore = useWorkStore()
const agentStore = useAgentStore()

// Privileges
const privilegeStore = usePrivilegeStore()
const canEdit = computed(() => privilegeStore.hasPrivilege(privileges.WORK_EDIT))
const canEditLab = computed(() => workDiagnostics?.canUse(privilegeStore.hasPrivilege) ?? false)

const terminalStatuses = new Set(['SUCCESS', 'ERROR'])
// RUN advances a fresh work or one waiting on internal coordination, planning, or
// a retired phase. It is unavailable for user-paused and terminal work_items.
const canRun = computed(() => {
    if (!work.value) return false
    if (!executionExpected.value) return false
    return !isManuallyPaused(work.value) && !terminalStatuses.has(work.value.status)
        && (work.value.status === 'CREATE' || work.value.paused)
})
// PAUSE is available for every live work that is not already user-paused.
const canPause = computed(() => {
    if (!work.value) return false
    if (!executionExpected.value) return false
    return !isManuallyPaused(work.value) && !terminalStatuses.has(work.value.status)
})
// RESUME is available only for user-paused work items.
const canResume = computed(() => {
    if (!work.value) return false
    if (!executionExpected.value) return false
    return isManuallyPaused(work.value) && !terminalStatuses.has(work.value.status)
})
const canForceTerminate = computed(() => {
    return Boolean(work.value && !terminalStatuses.has(work.value.status))
})
const canRetry = computed(() => Boolean(work.value && canRetryWork(work.value)))
// Distinguish user pauses from internal waiting states in the status badge.
const pauseState = computed(() => (work.value ? pauseBadge(work.value) : null))
const objectiveBlocker = computed(() => {
  const blocker = work.value?.data?.objective_blocker
  return work.value?.outcome === 'BLOCKED' && typeof blocker === 'string' ? blocker : ''
})
const objectiveNextAction = computed(() => {
  const action = work.value?.data?.work_plan?.next_action
  return typeof action === 'string' ? action : ''
})
const running = ref(false)
const pausing = ref(false)
const forceTerminating = ref(false)
const retrying = ref(false)
const topicSaving = ref(false)

interface DeliveryRecovery {
    status?: string
    filename?: string
    destination?: string
    child_work_id?: string
    tool?: string
}

const deliveryRecovery = computed<DeliveryRecovery | null>(() => {
    const marker = work.value?.data?.delivery_recovery
    return marker && typeof marker === 'object' ? marker as DeliveryRecovery : null
})
const isDeliveryRecoveryReady = computed(
    () => deliveryRecovery.value?.status === 'ready'
)

async function onRun() {
    if (!work.value) return
    running.value = true
    try {
        await workStore.runWork(work.value.id)
        $q.notify({
            message: t('work.notify.runSuccess'),
            color: 'positive',
            icon: 'check_circle',
            timeout: 3000,
            position: 'top'
        })
    } catch (err) {
        console.error('Failed to run work:', err)
        $q.notify({
            message: workModelError(err) || t('work.notify.runError'),
            color: 'negative',
            icon: 'error',
            timeout: 5000,
            position: 'top'
        })
    } finally {
        running.value = false
    }
}

async function onPause() {
    if (!work.value) return
    pausing.value = true
    try {
        const pausedWork = await workStore.pauseWork(work.value.id)
        work.value = mergeWorkSnapshot(work.value, pausedWork as WorkFull)
        $q.notify({
            message: t('work.notify.pauseSuccess'),
            color: 'positive',
            icon: 'pause_circle',
            timeout: 3000,
            position: 'top'
        })
    } catch (err) {
        console.error('Failed to pause work:', err)
        $q.notify({
            message: apiErrorDetail(err) || t('work.notify.pauseError'),
            color: 'negative',
            icon: 'error',
            timeout: 5000,
            position: 'top'
        })
    } finally {
        pausing.value = false
    }
}

async function onRetry() {
    if (!work.value || retrying.value) return
    retrying.value = true
    const deliveryOnly = isDeliveryRecoveryReady.value
    try {
        const retried = await workStore.retryWork(work.value.id, work.value.revision)
        // The retry response is the committed transition. Apply it immediately so
        // the stale failure disappears before the scheduler's next WebSocket event.
        if (retried.id === work.value.id) {
            work.value = mergeWorkSnapshot(work.value, retried as WorkFull)
        } else {
            emit('refresh')
            onWorkClick(retried.id)
        }
        $q.notify({
            message: t(
                deliveryOnly
                    ? 'work.notify.deliveryRetrySuccess'
                    : 'work.notify.retrySuccess'
            ),
            color: 'positive',
            icon: 'replay',
            timeout: 3000,
            position: 'top'
        })
    } catch (err) {
        $q.notify({
            message: workModelError(err) || apiErrorDetail(err) || t('work.notify.retryError'),
            color: 'negative',
            icon: 'error',
            timeout: 5000,
            position: 'top'
        })
    } finally {
        retrying.value = false
    }
}

async function onResume() {
    if (!work.value) return
    pausing.value = true
    try {
        await workStore.resumeWork(work.value.id)
        $q.notify({
            message: t('work.notify.resumeSuccess'),
            color: 'positive',
            icon: 'play_circle',
            timeout: 3000,
            position: 'top'
        })
    } catch (err) {
        console.error('Failed to resume work:', err)
        $q.notify({
            message: workModelError(err) || t('work.notify.resumeError'),
            color: 'negative',
            icon: 'error',
            timeout: 5000,
            position: 'top'
        })
    } finally {
        pausing.value = false
    }
}

async function saveTopic(topicId: string | null): Promise<void> {
    if (!work.value || topicSaving.value || !canEdit.value) return
    topicSaving.value = true
    try {
        const updated = await workStore.updateWork(work.value.id, {
            expected_revision: work.value.revision,
            topic_id: topicId,
        })
        work.value = mergeWorkSnapshot(work.value, updated as WorkFull)
        $q.notify({
            message: t('topic.assignmentUpdated'),
            color: 'positive',
            icon: 'folder',
            timeout: 2500,
            position: 'top',
        })
    } catch (err) {
        console.error('Failed to update work topic:', err)
        $q.notify({
            message: t('topic.assignmentUpdateError'),
            color: 'negative',
            icon: 'error',
            timeout: 4000,
            position: 'top',
        })
    } finally {
        topicSaving.value = false
    }
}

function confirmForceTerminate() {
    if (!work.value || forceTerminating.value) return
    showConfirmationDialog({
        title: t('work.detail.forceTerminateConfirmTitle'),
        message: t('work.detail.forceTerminateConfirmMessage', { label: work.value.label }),
        cancel: true,
        flatActions: true,
        ok: {
            label: t('work.detail.forceTerminateConfirmAction'),
            color: 'negative'
        },
    }).onOk(() => {
        void onForceTerminate()
    })
}

async function onForceTerminate() {
    if (!work.value) return
    forceTerminating.value = true
    try {
        await workStore.forceTerminateWork(work.value.id, work.value.revision)
        $q.notify({
            message: t('work.notify.forceTerminateSuccess'),
            color: 'positive',
            icon: 'check_circle',
            timeout: 4000,
            position: 'top'
        })
    } catch (err) {
        console.error('Failed to force-terminate work:', err)
        $q.notify({
            message: t('work.notify.forceTerminateError'),
            color: 'negative',
            icon: 'error',
            timeout: 5000,
            position: 'top'
        })
    } finally {
        forceTerminating.value = false
    }
}

// System work_items were removed with the legacy work tree.
const isSystemWork = computed(() => false)

// Export JSON directly to the clipboard.
const exportableWorkJson = computed(() => {
    if (!work.value) return ''
    try {
        return JSON.stringify(work.value, null, 2)
    } catch {
        return '{}'
    }
})

async function copyJsonToClipboard() {
    try {
        await navigator.clipboard.writeText(exportableWorkJson.value)
        // Keep the confirmation unobtrusive.
        $q.notify({
            message: t('work.notify.jsonCopied'),
            color: 'positive',
            icon: 'check_circle',
            timeout: 2000,
            position: 'top'
        })
    } catch (err) {
        console.error('Failed to copy JSON:', err)
        $q.notify({
            message: t('work.notify.copyError'),
            color: 'negative',
            icon: 'error',
            timeout: 3000,
            position: 'top'
        })
    }
}

async function copyWorkIdToClipboard() {
    if (!work.value) return
    try {
        await navigator.clipboard.writeText(work.value.id)
        $q.notify({
            message: t('work.notify.idCopied'),
            color: 'positive',
            icon: 'check_circle',
            timeout: 1500,
            position: 'top'
        })
    } catch (err) {
        console.error('Failed to copy Work identifier:', err)
        $q.notify({
            message: t('work.notify.copyError'),
            color: 'negative',
            icon: 'error',
            timeout: 3000,
            position: 'top'
        })
    }
}

// Date formatting helper
function formatDate(dateStr: string | null | undefined): string {
    if (!dateStr) return '-'
    const date = new Date(dateStr)
    return date.toLocaleString(locale.value, {
        day: '2-digit',
        month: '2-digit',
        year: 'numeric',
        hour: '2-digit',
        minute: '2-digit',
        second: '2-digit'
    })
}

const props = defineProps<{
    workId: string | null
}>()

const emit = defineEmits<{
    'refresh': []
    'delete': [work: WorkFull]
    'work-change': [workId: string]
}>()

// Navigate to a parent or child work item.
function onWorkClick(workId: string) {
    emit('work-change', workId)
}

function onDelete() {
    if (!work.value) return
    emit('delete', work.value)
}

// Work loading state
const work = ref<WorkFull | null>(null)
const { snapshots: activitySnapshots, unavailable: activityUnavailable, resultFor } = useWorkActivity(() => work.value ? [work.value] : [])
const mailProfileRouting = computed(() => work.value ? activitySnapshots.value[work.value.id]?.mail_profile_routing : null)
const missingDispatcher = computed(() => work.value?.dispatch_result?.policy_notes?.includes('Dispatcher model not configured'))
const usedStandardModel = computed(() => work.value?.execution_result?.metadata?.model_fallback_used === true)
const executionResultForDisplay = computed<AIResult | null>(() => work.value ? resultFor(work.value) : null)
const working = computed(() => Boolean(work.value && shouldAnimateWorkStatus({ ...work.value,
    operationalState: activitySnapshots.value[work.value.id]?.operational.operational_state })))
const currentWorkAgent = ref<Agent | null>(null)
const requesterAgent = ref<Agent | null>(null)
const creatorUser = ref<User | null>(null)
const loading = ref(false)
const error = ref<string | null>(null)
let loadWorkRequest = 0
let liveRefreshInFlight = false
const feedbackContent = computed(() => work.value?.feedback?.trim() || '')
const contextCapsule = computed<WorkContextCapsule | null>(() => {
    const raw = work.value?.data?.interlocutor_context
    if (!raw || typeof raw !== 'object') return null
    const capsule = raw as Partial<WorkContextCapsule>
    if (
        capsule.version !== 1
        || typeof capsule.contact_memory_item_id !== 'string'
        || !Array.isArray(capsule.entries)
        || typeof capsule.created_at !== 'string'
    ) return null
    return capsule as WorkContextCapsule
})

function contextKindIcon(kind: WorkContextKind): string {
    return {
        conversation: 'forum',
        work: 'psychology',
        resource: 'description',
        memory: 'memory',
    }[kind]
}
const childWorkEffort = computed(() => work.value?.parent_id && work.value.effort ? work.value.effort : null)
const isAwaitCoordinationWork = computed(() => {
    const current = work.value
    if (!current) return false
    return current.coordination_type === 'await_reply'
        || current.is_coordination === true
        || Boolean((current.data as Record<string, unknown> | undefined)?.awaiting_reply)
})
const executionExpected = computed(() => {
    if (!work.value) return true
    if (work.value.execution_expected === false) return false
    return !isAwaitCoordinationWork.value
})
const awaitPeerLabel = computed(() => {
    const marker = (work.value?.data as Record<string, unknown> | undefined)?.awaiting_reply
    if (!marker || typeof marker !== 'object') return t('work.detail.waitingColleague')
    const data = marker as Record<string, unknown>
    return String(data.peer_display || data.peer_user_id || t('work.detail.waitingColleague'))
})

function getEffortColor(effort: string): string {
    switch (effort) {
        case 'high': return 'solaire-orange'
        case 'standard': return 'solaire-gray'
        default: return 'grey'
    }
}

// Planner-defined steps and cursor-based progress.
const planSteps = computed<Array<{ objective?: string; label?: string }>>(
  () => (work.value?.plan?.steps as Array<{ objective?: string; label?: string }>) ?? []
)
const planCursor = computed(() => Number(work.value?.plan?.cursor ?? 0))
function planStepState(idx: number): 'done' | 'current' | 'failed' | 'pending' {
  if (work.value && getWorkDisplayStatus(work.value) === 'SUCCESS') return 'done'
  if (idx < planCursor.value) return 'done'
  if (idx === planCursor.value) return work.value?.status === 'ERROR' ? 'failed' : 'current'
  return 'pending'
}
function planStepIcon(idx: number): string {
  const state = planStepState(idx)
  return state === 'done' ? 'check_circle'
    : state === 'failed' ? 'error'
    : state === 'current' ? 'hourglass_top'
    : 'radio_button_unchecked'
}
function planStepColor(idx: number): string {
  const state = planStepState(idx)
  return state === 'done' ? 'positive'
    : state === 'failed' ? 'negative'
    : state === 'current' ? 'primary'
    : 'grey-5'
}

// Persisted child work items and parent work item used for tree navigation.
const children = ref<WorkChildSummary[]>([])
const childrenState = ref<'idle' | 'loading' | 'ready' | 'error'>('idle')
const parentWork = ref<Work | null>(null)
let relationRequest: { reload: boolean } | null = null

// Prefer the live WebSocket-updated store version when available.
const displayChildren = computed(() =>
  children.value.map(child => {
    const recent = workStore.recentWorkItems.find(work => work.id === child.id)
    return recent ? mergeWorkSnapshot<WorkChildSummary>(child, recent) : child
  })
)
const activeReplyWaits = computed(() => displayChildren.value.flatMap((child) => {
  if (terminalStatuses.has(child.status)) return []
  const marker = child.data?.awaiting_reply
  if (!marker || typeof marker !== 'object') return []
  const data = marker as Record<string, unknown>
  return [{
    id: child.id,
    question: child.objective?.trim() || '',
    peer: String(data.peer_display || data.peer_user_id || data.process_label || t('work.detail.waitingColleague')),
    deadline: data.deadline ? String(data.deadline) : null,
  }]
}))
const resolvedByWork = computed<WorkChildSummary | null>(() => {
  if (!work.value) return null
  const resolvedId = work.value.resolved_by_work_id
  if (resolvedId) {
    const byId = displayChildren.value.find(c => c.id === resolvedId)
    if (byId) return byId
  }
  return displayChildren.value.find(c => {
    const data = c.data as Record<string, unknown> | undefined
    return data?.resolves_await === work.value?.id
  }) ?? null
})

interface PlanRow { idx: number; label: string; objective?: string; child?: WorkChildSummary }
const plannedRows = computed<PlanRow[]>(() => {
  if (!planSteps.value.length) return []
  const byStep = new Map<number, WorkChildSummary>()
  for (const c of displayChildren.value) {
    const step = Number((c.data as Record<string, unknown> | undefined)?.plan_step ?? -1)
    if (step >= 0) byStep.set(step, c)
  }
  return planSteps.value.map((s, idx) => ({
    idx,
    label: s.label || t('work.detail.planStep', { n: idx + 1 }),
    objective: s.objective,
    child: byStep.get(idx),
  }))
})

const childWorkRows = computed<PlanRow[]>(() => {
  const rows = plannedRows.value
  const linkedChildren = new Set(rows.map(row => row.child?.id))
  const otherRows = displayChildren.value.filter(child => !linkedChildren.has(child.id)).map((child, idx) => ({
    idx: rows.length + idx,
    label: child.label,
    objective: child.objective ?? undefined,
    child,
  }))
  return [...rows, ...otherRows]
})

function isCompletedChildWork(row: PlanRow): boolean {
  return row.child !== undefined && getWorkDisplayStatus(row.child) === 'SUCCESS'
}

const planDoneCount = computed(() => plannedRows.value.filter(isCompletedChildWork).length)
const childWorkDoneCount = computed(() => {
  if (work.value && getWorkDisplayStatus(work.value) === 'SUCCESS') return childWorkRows.value.length
  return childWorkRows.value.filter(isCompletedChildWork).length
})

function rowIcon(row: PlanRow): string {
  return row.child ? getWorkStatusIcon(getWorkDisplayStatus(row.child)) : planStepIcon(row.idx)
}
function rowColor(row: PlanRow): string {
  return row.child ? getWorkStatusColor(getWorkDisplayStatus(row.child)) : planStepColor(row.idx)
}

// Load child and parent work_items for navigation.
async function loadRelations(selected: WorkFull, reloadAfterPending = false): Promise<void> {
  if (props.workId !== selected.id) return
  if (relationRequest) {
    relationRequest.reload ||= reloadAfterPending
    return
  }
  const request = { reload: false }
  relationRequest = request
  if (childrenState.value === 'idle') childrenState.value = 'loading'
  try {
    try {
      const loadedChildren = await workService.getChildren(selected.id)
      if (relationRequest !== request) return
      const known = new Map(children.value.map(child => [child.id, child]))
      children.value = loadedChildren.map(child => {
        const live = workStore.latestWorkUpdate?.id === child.id ? workStore.latestWorkUpdate : null
        const previous = live ? mergeWorkSnapshot<WorkChildSummary>(known.get(child.id) ?? null, live) : known.get(child.id)
        return mergeWorkSnapshot(previous ?? null, child)
      })
      childrenState.value = 'ready'
    } catch (err) {
      if (relationRequest !== request) return
      const status = isAxiosError(err) ? err.response?.status : undefined
      if (status === 401 || status === 403 || status === 404) children.value = []
      childrenState.value = 'error'
    }
    if (!selected.parent_id) {
      parentWork.value = null
    } else {
      try {
        const loadedParent = await workService.getById(selected.parent_id)
        if (relationRequest === request) parentWork.value = loadedParent
      } catch (err) {
        if (relationRequest !== request) return
        console.error('Failed to load parent work item:', err)
        parentWork.value = null
      }
    }
  } finally {
    if (relationRequest === request) {
      relationRequest = null
      if (request.reload && work.value) void loadRelations(work.value)
    }
  }
}
const requesterVisible = computed(() => Boolean(work.value?.requester_agent_id != null || work.value?.created_by != null))
const assignedAgentName = computed(() => agentDisplayName(currentWorkAgent.value, work.value?.agent_id))
const requesterName = computed(() => {
    if (work.value?.requester_agent_id != null) {
        return agentDisplayName(requesterAgent.value, work.value.requester_agent_id)
    }
    return userDisplayName(creatorUser.value, work.value?.created_by)
})

function agentDisplayName(agent: Agent | null, fallbackId?: number | null): string {
    if (agent) {
        return `${agent.first_name} ${agent.last_name}`.trim()
    }
    if (fallbackId != null) return t('work.list.agentId', { id: fallbackId })
    return t('work.list.noAgent')
}

function userDisplayName(user: User | null, fallbackId?: number | null): string {
    if (user) return user.display_name || user.email
    if (fallbackId != null) return t('work.detail.userId', { id: fallbackId })
    return t('work.list.noAgent')
}

async function resolveAgent(id: number | null | undefined, fallback?: Agent | null): Promise<Agent | null> {
    if (id == null) return null
    if (fallback?.id === id) return fallback
    const cached = agentStore.agents.find(agent => agent.id === id)
    if (cached) return cached
    try {
        const response = await agentService.getAgent(id)
        return response.data
    } catch (err) {
        console.error('Failed to load work requester agent:', err)
        return null
    }
}

async function resolveUser(id: number | null | undefined): Promise<User | null> {
    if (id == null) return null
    try {
        return await authService.getUser(id)
    } catch (err) {
        console.error('Failed to load work creator user:', err)
        return null
    }
}

// Load the work item and its related agents.
async function loadWork() {
    const request = ++loadWorkRequest
    if (!props.workId) {
        work.value = null
        currentWorkAgent.value = null
        requesterAgent.value = null
        creatorUser.value = null
        return
    }
    const workId = props.workId

    loading.value = true
    error.value = null

    try {
        const { work: fullWork, agent } = await workStore.fetchWorkByIdWithAgent(workId)
        if (request !== loadWorkRequest || props.workId !== workId) return
        const liveWork = workStore.currentWork?.id === workId ? workStore.currentWork : null
        let mergedWork = liveWork
            ? mergeWorkSnapshot(fullWork, liveWork as WorkFull)
            : fullWork
        if (workStore.latestWorkUpdate?.id === workId) {
            mergedWork = mergeWorkSnapshot(mergedWork, workStore.latestWorkUpdate as WorkFull)
        }
        work.value = mergedWork
        currentWorkAgent.value = agent || null
        requesterAgent.value = null
        creatorUser.value = null
        const requester = await resolveAgent(mergedWork.requester_agent_id, agent || null)
        const creator = mergedWork.requester_agent_id == null ? await resolveUser(mergedWork.created_by) : null
        if (request !== loadWorkRequest || props.workId !== workId) return
        requesterAgent.value = requester
        creatorUser.value = creator
        void loadRelations(mergedWork)
    } catch (err) {
        if (request !== loadWorkRequest || props.workId !== workId) return
        error.value = err instanceof Error ? err.message : t('work.notify.loadError')
        console.error('Failed to load work:', err)
    } finally {
        if (request === loadWorkRequest) loading.value = false
    }
}

async function reconcileLiveWork(): Promise<void> {
    const current = work.value
    if (
        liveRefreshInFlight
        || !current
        || current.id !== props.workId
        || terminalStatuses.has(current.status)
    ) return

    liveRefreshInFlight = true
    const workId = current.id
    try {
        const snapshot = await workService.getFull(workId)
        if (work.value?.id !== workId || props.workId !== workId) return
        work.value = mergeWorkSnapshot(work.value, snapshot)
        workStore.applyWorkSnapshot(snapshot)
        // Child transitions are separate durable writes and do not necessarily
        // bump the selected parent's revision.
        void loadRelations(work.value)
    } catch (err) {
        // WebSocket remains the primary path. A transient reconciliation error
        // should not replace an already rendered work with an error screen.
        console.warn('Failed to reconcile live work:', err)
    } finally {
        liveRefreshInFlight = false
    }
}

// Watch for workId changes
watch(() => props.workId, () => {
    relationRequest = null
    children.value = []
    childrenState.value = 'idle'
    parentWork.value = null
    void loadWork()
}, { immediate: true })

// The store updates currentWork on each work item.update WebSocket event. Its payload
// serializes the complete Work schema, equivalent to WorkFull, so merge changes
// into the displayed work without fetching it again.
watch(() => workStore.currentWork, (updated) => {
    if (updated && work.value && updated.id === work.value.id) {
        work.value = mergeWorkSnapshot(work.value, updated as WorkFull)
    }
})

// Apply child and parent updates immediately even when they are outside the
// currently filtered/paginated work list.
watch(() => workStore.latestWorkUpdate, (updated) => {
    if (!updated || !work.value) return
    if (updated.id === work.value.id) {
        work.value = mergeWorkSnapshot(work.value, updated as WorkFull)
        return
    }
    const childIndex = children.value.findIndex(child => child.id === updated.id)
    if (childIndex >= 0) {
        const next = [...children.value]
        next[childIndex] = mergeWorkSnapshot<WorkChildSummary>(next[childIndex], updated)
        children.value = next
    } else if (updated.parent_id === work.value.id) {
        void loadRelations(work.value, true)
    }
    if (parentWork.value?.id === updated.id) {
        parentWork.value = mergeWorkSnapshot(parentWork.value, updated)
    }
}, { flush: 'sync' })

// Socket.IO events are intentionally ephemeral. Reconcile active details as a
// safety net for brief disconnects and events emitted during initial loading.
registerInterval(() => void reconcileLiveWork(), 5000)

// Refresh child statuses when the plan cursor advances.
watch(() => Number(work.value?.plan?.cursor ?? -1), (next, prev) => {
    if (next !== prev && work.value) void loadRelations(work.value, true)
})

// Initial materialization creates the whole tree at once. WebSocket events may
// arrive after the detail view's first load, so reload relations when new children
// appear in the live list.
watch(
    () => workStore.recentWorkItems.filter(c => c.parent_id === work.value?.id).map(c => c.id).join(','),
    (next, prev) => {
        if (next !== prev && work.value) void loadRelations(work.value, true)
    }
)


// Delegate status presentation to the shared service.


function getHeaderBgClass(status?: string | null): string {
    // Background colors by status.
    const bgClasses: Record<string, string> = {
        'CREATE': 'bg-grey-1',
        'DISPATCH': 'bg-solaire-violet-light',
        'EXEC': 'bg-solaire-blue-light',
        'PLAN': 'bg-solaire-cyan-light',
        'SUCCESS': 'bg-positive-1',
        'BLOCKED': 'bg-solaire-orange-light',
        'ERROR': 'bg-negative-1'
    }
    return bgClasses[status ?? ''] || 'bg-grey-1'
}

</script>

<style scoped>
.work-model-warning, .work-mail-profile {
    background: var(--solaire-orange-light);
    color: inherit;
}
.work-model-warning :deep(.q-banner__avatar), .work-mail-profile :deep(.q-banner__avatar) { color: var(--solaire-orange-accent); }
:global(.body--dark) .work-model-warning, :global(.body--dark) .work-mail-profile { background: var(--solaire-orange-dark); }

.work-objective-blocker {
    white-space: pre-line;
    overflow-wrap: anywhere;
}
.work-detail {
    min-height: 400px;
}

.work-overview-block {
    min-width: 0;
}

.work-overview .work-overview-topic {
    padding: 0;
}

.work-header-row {
    gap: 8px;
}

.work-id {
    font-family: monospace;
    overflow-wrap: anywhere;
}

.work-header-agent {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    max-width: 260px;
    padding: 2px 8px 2px 2px;
    border-radius: 999px;
    background: rgba(255, 255, 255, 0.72);
    color: #3c4043;
    font-size: 12px;
    line-height: 1.2;
}

.work-header-agent-name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
}

body.body--dark .work-header-agent {
    background: rgba(0, 0, 0, 0.22);
    color: #f5f5f5;
}

.work-metadata {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 12px;
}

.work-metadata-item {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
}

.work-metadata-avatar {
    flex: 0 0 32px;
}

.work-metadata-label {
    color: #667085;
    font-size: 12px;
    line-height: 1.2;
}

body.body--dark .work-metadata-label {
    color: #98a2b8;
}

.context-capsule-excerpt {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
}

.context-capsule-reference {
    font-family: monospace;
    overflow-wrap: anywhere;
}

.bg-grey-1 {
    background-color: rgba(158, 158, 158, 0.1);
}

.bg-solaire-blue-light {
    background-color: rgba(25, 118, 210, 0.1);
}

.bg-info-1 {
    background-color: rgba(0, 123, 255, 0.1);
}

.bg-positive-1 {
    background-color: rgba(33, 186, 69, 0.1);
}

.bg-negative-1 {
    background-color: rgba(193, 0, 21, 0.1);
}

.bg-solaire-violet-light {
    background-color: rgba(156, 39, 176, 0.1);
}

.bg-solaire-cyan-light {
    background-color: rgba(0, 150, 136, 0.1);
}

/* Hover effects for clickable work items */
.hoverable-card {
    transition: all 0.2s ease;
}

.hoverable-card:hover {
    background-color: rgba(25, 118, 210, 0.05);
    border-color: #1976d2;
}

.hoverable-item {
    transition: all 0.2s ease;
}

.hoverable-item:hover {
    background-color: rgba(25, 118, 210, 0.05);
}

/* Preformatted result display */
.result-pre {
    white-space: pre-wrap;
    word-break: break-word;
    margin: 0;
    font-family: monospace;
}
</style>
