<template>
  <button
    v-if="!hideTrigger"
    type="button"
    class="topic-badge-shell"
    :class="{ 'topic-badge-shell--regular': size === 'regular' }"
    :disabled="disabled"
    :aria-label="triggerLabel || (canReassignTopic ? displayTitle : auditLabel)"
    @click.stop="activate ? activate() : openBadge()"
  >
    <q-badge outline color="solaire-iris" class="topic-badge no-wrap">
      <q-icon name="folder" :size="size === 'regular' ? '13px' : '10px'" class="q-mr-xs" />
      <span class="topic-badge-title ellipsis">{{ displayTitle }}</span>
    </q-badge>
    <q-tooltip>{{ displayTitle }}</q-tooltip>
  </button>

  <TopicPickerDialog v-if="picking" v-model="picking" :topic-id="topicId" allow-create
    :clearable="false" :busy="topicChangeLoading" @select="changeTopic">
    <template #actions>
      <q-btn v-if="topicId" flat round dense icon="info_outline" :aria-label="auditLabel" :disable="topicChangeLoading" @click="openAssignmentAudit">
        <q-tooltip>{{ auditLabel }}</q-tooltip>
      </q-btn>
    </template>
    <q-checkbox v-if="subjectKind === 'message'" v-model="following" dense class="q-mt-sm"
      :disable="topicChangeLoading" :label="t('topic.assignmentAudit.changeFollowingSameTopic')" />
    <q-banner v-if="topicChangeError" role="alert" rounded class="bg-solaire-red-light text-negative q-mt-sm">
      {{ topicChangeError }}
    </q-banner>
  </TopicPickerDialog>

  <q-dialog v-model="auditOpen">
    <q-card class="topic-assignment-audit-card galaris-dialog-card">
      <q-card-section class="galaris-dialog-title row items-center no-wrap">
        <q-icon name="rule_folder" size="22px" class="q-mr-sm" />
        <div class="text-h6 ellipsis">{{ t('topic.assignmentAudit.title') }}</div>
        <q-space />
        <q-btn
          v-close-popup
          flat
          round
          dense
          icon="close"
          :aria-label="t('topic.assignmentAudit.close')"
        />
      </q-card-section>

      <q-separator />

      <div class="galaris-dialog-body">
        <q-card-section v-if="auditLoading" class="row justify-center q-pa-xl">
          <q-spinner color="primary" size="36px" />
        </q-card-section>

        <q-card-section v-else-if="auditError">
          <q-banner rounded class="bg-solaire-red-light text-negative">
            <q-icon name="error_outline" class="q-mr-xs" />
            {{ auditError }}
          </q-banner>
        </q-card-section>

        <template v-else-if="audit">
          <q-card-section>
            <div class="row items-center q-gutter-sm q-mb-md">
              <q-badge outline color="solaire-iris" class="topic-badge no-wrap">
                <q-icon name="folder" size="12px" class="q-mr-xs" />
                {{ displayTitle }}
              </q-badge>
              <q-chip
                v-if="topicId"
                dense
                :color="audit.origin === 'dream' ? 'primary' : 'grey-7'"
                text-color="white"
                :icon="audit.origin === 'dream' ? 'bedtime' : 'person'"
              >
                {{ t(`topic.assignmentAudit.origins.${audit.origin}`) }}
              </q-chip>
              <q-chip v-if="audit.human_confirmed" dense outline color="secondary" icon="how_to_reg">
                {{ t('topic.assignmentAudit.humanConfirmed') }}
              </q-chip>
            </div>

            <template v-if="audit.origin === 'dream'">
              <div class="topic-assignment-field">
                <div class="text-caption text-grey-7">{{ t('topic.assignmentAudit.action') }}</div>
                <div class="text-weight-medium">
                  {{ audit.action ? t(`topic.assignmentAudit.actions.${audit.action}`) : t('topic.assignmentAudit.unknownAction') }}
                </div>
              </div>
              <div class="topic-assignment-field">
                <div class="text-caption text-grey-7">{{ t('topic.assignmentAudit.reason') }}</div>
                <div>{{ audit.reason || t('topic.assignmentAudit.noReason') }}</div>
              </div>
              <div v-if="audit.confidence !== null" class="topic-assignment-field">
                <div class="text-caption text-grey-7">{{ t('topic.assignmentAudit.confidence') }}</div>
                <div>{{ formatConfidence(audit.confidence) }}</div>
              </div>
              <div v-if="audit.decided_at" class="topic-assignment-field">
                <div class="text-caption text-grey-7">{{ t('topic.assignmentAudit.decidedAt') }}</div>
                <div>{{ formatDate(audit.decided_at) }}</div>
              </div>
              <div v-if="audit.dream_receipt_id" class="topic-assignment-field">
                <div class="text-caption text-grey-7">{{ t('topic.assignmentAudit.dreamAction') }}</div>
                <div class="text-mono text-caption">{{ audit.dream_receipt_id }}</div>
              </div>
            </template>

            <q-banner v-else rounded class="bg-grey-2 text-grey-8">
              <q-icon name="person" class="q-mr-xs" />
              {{ t(topicId ? 'topic.assignmentAudit.manualHint' : 'topic.unassignedBadge') }}
            </q-banner>
          </q-card-section>
        </template>
      </div>
      <template v-if="audit && (canOpenTopic || (audit.dream_receipt_id && canOpenDream))">
        <q-separator />
        <q-card-actions align="right" class="galaris-dialog-actions">
          <q-btn
            v-if="canOpenTopic"
            no-caps
            color="solaire-iris"
            icon="folder_open"
            :label="t('topic.assignmentAudit.openTopic')"
            @click="openTopic"
          />
          <q-btn
            v-if="audit.dream_receipt_id && canOpenDream"
            no-caps
            color="primary"
            icon="bedtime"
            :label="t('topic.assignmentAudit.openDreamAction')"
            @click="openDreamAction(audit.dream_receipt_id)"
          />
        </q-card-actions>
      </template>
    </q-card>
  </q-dialog>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useRouter } from 'vue-router'
import { useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { apiErrorDetail } from '@/core/api'
import { privileges } from '@/core/authorize'
import { usePrivilegeStore } from '@/core/authorize/facade'
import { topicService } from '../services/topicService'
import TopicPickerDialog from './TopicPickerDialog.vue'
import type {
  TopicAssignmentAudit,
  TopicAssignmentChangeScope,
  TopicAssignmentSubjectKind,
} from '../types'

const props = withDefaults(defineProps<{
  topicId: string | null
  title?: string
  subjectKind?: TopicAssignmentSubjectKind
  subjectId?: string
  allowTopicChange?: boolean
  hideTrigger?: boolean
  disabled?: boolean
  triggerLabel?: string
  activate?: () => void
  size?: 'compact' | 'regular'
  reassignTopic?: (
    topicId: string,
    scope: TopicAssignmentChangeScope,
  ) => Promise<number>
}>(), {
  allowTopicChange: true,
  size: 'compact',
  reassignTopic: undefined,
})

const { t } = useI18n()
const router = useRouter()
const $q = useQuasar()
const privilegeStore = usePrivilegeStore()
const auditOpen = ref(false)
const auditLoading = ref(false)
const auditError = ref('')
const audit = ref<TopicAssignmentAudit | null>(null)
const picking = ref(false)
const following = ref(false)
const topicChangeLoading = ref(false)
const topicChangeError = ref('')
const canOpenTopic = computed(() => (
  Boolean(props.topicId) && (privilegeStore.hasPrivilege(privileges.TOPIC_ACCESS)
  || privilegeStore.hasPrivilege(privileges.TOPIC_EDIT))
))
const canOpenDream = computed(() => privilegeStore.hasPrivilege(privileges.DREAM_ACCESS)
  && privilegeStore.hasPrivilege(privileges.AGENT_MANAGE_ALL))
const canReassignTopic = computed(() => (
  props.allowTopicChange
  && ['message', 'document', 'dataset'].includes(props.subjectKind || '')
  && Boolean(props.reassignTopic)
  && privilegeStore.hasPrivilege(privileges.TOPIC_EDIT)
))
const displayTitle = computed(() => props.topicId ? props.title?.trim() || t('topic.unnamedBadge') : t('topic.unassignedBadge'))
const auditLabel = computed(() => t('topic.assignmentAudit.open', { title: displayTitle.value }))
// Resource editors temporarily disable changes while their request is in flight.
watch([canReassignTopic, topicChangeLoading], ([allowed, saving]) => {
  if (!allowed && !saving) picking.value = false
})
let auditGeneration = 0
let disposed = false
watch(() => [props.topicId, props.subjectId, props.subjectKind], () => { auditGeneration++; auditOpen.value = picking.value = false }, { flush: 'sync' })
watch(auditOpen, open => { if (!open) auditGeneration++ }, { flush: 'sync' })
onBeforeUnmount(() => { disposed = true; auditGeneration++ })

function openBadge() {
  if (!canReassignTopic.value) return openAssignmentAudit()
  following.value = false
  topicChangeError.value = ''
  picking.value = true
}

async function openAssignmentAudit(): Promise<void> {
  if (!props.subjectKind || !props.subjectId) {
    openTopic()
    return
  }
  auditOpen.value = true
  const generation = ++auditGeneration
  auditLoading.value = true
  auditError.value = ''
  audit.value = null
  if (!props.topicId) {
    audit.value = { topic_id: '', subject_id: props.subjectId, subject_kind: props.subjectKind,
      origin: 'manual', reason: null, action: null, confidence: null, human_confirmed: false,
      dream_receipt_id: null, dream_mechanism_key: null, dream_subject_kind: null, dream_subject_id: null, decided_at: null }
    auditLoading.value = false
    return
  }
  try {
    const result = await topicService.assignmentAudit({
      topicId: props.topicId,
      subjectKind: props.subjectKind,
      subjectId: props.subjectId,
    })
    if (generation === auditGeneration) audit.value = result
  } catch (error) {
    if (generation === auditGeneration) auditError.value = apiErrorDetail(error) ?? t('topic.assignmentAudit.loadError')
  } finally {
    if (generation === auditGeneration) auditLoading.value = false
  }
}

async function changeTopic(id: string | null): Promise<void> {
  if (!id || !canReassignTopic.value || topicChangeLoading.value || !props.reassignTopic) return
  const scope = following.value ? 'following_same_topic' : 'message'
  const subjectId = props.subjectId, subjectKind = props.subjectKind
  topicChangeLoading.value = true
  topicChangeError.value = ''
  try {
    const updated = await props.reassignTopic(id, scope)
    if (disposed || subjectId !== props.subjectId || subjectKind !== props.subjectKind) return
    picking.value = false
    $q.notify({
      type: 'positive',
      message: subjectKind === 'message' ? t('topic.assignmentAudit.changeSuccess', { count: updated }) : t('topic.assignmentUpdated'),
    })
  } catch (error) {
    if (!disposed && subjectId === props.subjectId && subjectKind === props.subjectKind) {
      const message = apiErrorDetail(error)
        ?? t(subjectKind === 'message' ? 'topic.assignmentAudit.changeError' : 'topic.assignmentUpdateError')
      if (picking.value) topicChangeError.value = message
      else $q.notify({ type: 'negative', message })
    }
  } finally {
    topicChangeLoading.value = false
  }
}

function openTopic(): void {
  if (!canOpenTopic.value || !props.topicId) return
  picking.value = auditOpen.value = false
  void router.push(`/topic/${encodeURIComponent(props.topicId)}`)
}

function openDreamAction(receiptId: string): void {
  picking.value = auditOpen.value = false
  void router.push({ path: '/dream', query: { receipt_id: receiptId } })
}

function formatConfidence(value: number): string {
  return new Intl.NumberFormat(undefined, {
    style: 'percent',
    maximumFractionDigits: 0,
  }).format(value)
}

function formatDate(value: string): string {
  return new Intl.DateTimeFormat(undefined, {
    dateStyle: 'short',
    timeStyle: 'medium',
  }).format(new Date(value))
}
defineExpose({ open: openBadge })
</script>

<style scoped>
.topic-badge-shell {
  display: inline-flex;
  min-width: 0;
  max-width: min(100%, 32rem);
  padding: 0;
  border: 0;
  background: transparent;
  color: inherit;
  font: inherit;
  vertical-align: middle;
}

.topic-badge-shell {
  cursor: pointer;
}

.topic-badge-shell:focus-visible {
  border-radius: 4px;
  outline: 2px solid var(--q-primary);
  outline-offset: 1px;
}

.topic-badge {
  min-width: 0;
  max-width: 100%;
  padding: 1px 5px;
  font-size: 10px;
  font-weight: 500;
  line-height: 1.25;
}

.topic-badge-shell--regular > .topic-badge {
  height: 24px;
  min-height: 24px;
  padding: 4px 7px;
  font-size: 12px;
  font-weight: 400;
  line-height: 1;
}

.topic-badge-title {
  min-width: 0;
}

.topic-assignment-audit-card {
  width: min(94vw, 620px);
  max-width: 620px;
}

.topic-assignment-field + .topic-assignment-field {
  margin-top: 14px;
}
</style>
