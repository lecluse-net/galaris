<template>
    <q-card flat bordered class="prompt-editor">
        <q-card-section class="q-pb-sm">
            <div class="row items-start justify-between q-col-gutter-sm">
                <div class="col">
                    <div class="text-subtitle2">{{ t(field.labelKey) }}</div>
                    <div v-if="field.descriptionKey" class="text-caption text-grey-7 q-mt-xs">
                        {{ t(field.descriptionKey) }}
                    </div>
                </div>
                <q-chip
                    dense
                    :color="status.color"
                    :text-color="status.textColor"
                    :icon="status.icon"
                >
                    {{ status.label }}
                </q-chip>
            </div>
        </q-card-section>

        <q-banner
            v-if="metadata?.default_changed"
            rounded
            class="prompt-editor__conflict bg-solaire-orange-light text-solaire-orange q-mx-md q-mb-md"
        >
            <template #avatar><q-icon name="difference" color="warning" /></template>
            <div class="text-subtitle2">{{ t('promptEditor.defaultChangedTitle') }}</div>
            <div class="text-body2">{{ t('promptEditor.defaultChangedMessage') }}</div>
            <template #action>
                <q-btn outline

                    no-caps
                    color="solaire-orange"
                    :label="t('promptEditor.keepCustom')"
                    :loading="savingAction === 'keep_custom'"
                    :disable="!canEdit || saving || conflicted"
                    @click="keepCustom"
                />
                <q-btn
                    unelevated
                    no-caps
                    color="primary"
                    :label="t('promptEditor.useNewDefault')"
                    :disable="!canEdit || saving || conflicted"
                    @click="openUseDefaultDialog"
                />
            </template>
        </q-banner>

        <q-card-section class="q-pt-none">
            <SettingDraftConflict v-if="conflicted && canEdit" :saving="saving" @discard="discard" @save="save(true)" />
            <div v-if="stages.length && canEdit" class="q-mb-sm">
                <div class="row items-center q-col-gutter-sm">
                    <div class="col-12 col-sm-auto text-weight-medium">{{ t('promptEditor.insertIf') }}</div>
                    <div class="col-12 col-sm">
                        <q-select outlined dense :model-value="null" :label="t('promptEditor.stage')"
                            :options="stages" emit-value :disable="saving"
                            @update:model-value="insertCondition('stage', $event)" />
                    </div>
                    <div v-if="promptServiceSelect" class="col-12 col-sm">
                        <component :is="promptServiceSelect" :disable="saving"
                            @select="insertCondition('service', $event)" />
                    </div>
                </div>
                <div class="text-caption text-grey-7 q-mt-xs">{{ t('promptEditor.insertHint') }}</div>
            </div>
            <CodeEditor
                ref="editor"
                v-model="draft"
                language="markdown"
                :label="t('promptEditor.content')"
                :visible-lines="field.visibleLines ?? 18"
                :readonly="!canEdit || saving"
                :show-error="false"
            />

            <div class="row items-center q-gutter-sm q-mt-md">
                <q-btn
                    color="primary"
                    icon="save"
                    no-caps
                    :label="t('promptEditor.save')"
                    :loading="savingAction === 'save'"
                    :disable="!canEdit || saving || !dirty || conflicted"
                    @click="save()"
                />
                <q-btn
                    outline
                    color="primary"
                    icon="restore"
                    no-caps
                    :label="t('promptEditor.restoreDefault')"
                    :disable="!canEdit || saving || conflicted || !metadata?.customized"
                    @click="openUseDefaultDialog"
                />
                <q-btn outline

                    color="primary"
                    :icon="showDiff ? 'visibility_off' : 'difference'"
                    no-caps
                    :label="t(showDiff ? 'promptEditor.hideDiff' : 'promptEditor.showDiff')"
                    @click="showDiff = !showDiff"
                />
            </div>

            <q-slide-transition>
                <div v-if="showDiff" class="prompt-editor__diff q-mt-md">
                    <div class="row items-center q-gutter-md text-caption q-mb-sm">
                        <span><q-icon name="remove" color="negative" /> {{ t('promptEditor.defaultVersion') }}</span>
                        <span><q-icon name="add" color="positive" /> {{ t('promptEditor.editedVersion') }}</span>
                    </div>
                    <pre class="prompt-editor__diff-lines"><span
                        v-for="(line, index) in diffLines"
                        :key="`${index}-${line.kind}`"
                        :class="`prompt-editor__diff-line prompt-editor__diff-line--${line.kind}`"
                    ><span class="prompt-editor__diff-marker">{{ diffMarker(line.kind) }}</span>{{ line.text || ' ' }}</span></pre>
                </div>
            </q-slide-transition>
        </q-card-section>
    </q-card>

    <q-dialog data-confirmation v-model="useDefaultDialog">
        <q-card class="prompt-editor__dialog galaris-dialog-card">
            <DialogHeader :title="t('promptEditor.restoreTitle')" :close-label="t('common.close')" />
            <q-card-section class="galaris-dialog-body">{{ t('promptEditor.restoreMessage') }}</q-card-section>
            <q-separator />
            <q-card-actions class="galaris-dialog-actions" align="right">
                <q-btn outline color="primary" v-close-popup  no-caps :label="t('common.cancel')" />
                <q-btn data-autofocus
                    unelevated
                    no-caps
                    color="primary"
                    :label="t('promptEditor.useDefault')"
                    :loading="savingAction === 'use_default'"
                    @click="useDefault"
                />
            </q-card-actions>
        </q-card>
    </q-dialog>
</template>

<script setup lang="ts">
import { DialogHeader } from '@/core/util'
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useQuasar } from 'quasar'
import { usePrivilegeStore } from '@/core/authorize'
import { promptServiceSelect } from '../bridgeSettings'
import { parameterEditPrivilege } from '../access'
import { CodeEditor } from '@/core/util'
import type { PromptAction } from '../services/paramsService'
import type { SettingField } from '../settingsTypes'
import { useParamsStore } from '../stores/paramsStore'
import { useSettingDraft } from '../useSettingDraft'
import SettingDraftConflict from './SettingDraftConflict.vue'

type DiffKind = 'same' | 'added' | 'removed'
interface DiffLine { kind: DiffKind; text: string }
type PersistAction = 'save' | PromptAction
type SavingAction = PersistAction | null

const { field } = defineProps<{ field: SettingField }>()
const { t } = useI18n()
const $q = useQuasar()
const paramsStore = useParamsStore()
const privilegeStore = usePrivilegeStore()
const showDiff = ref(false)
const useDefaultDialog = ref(false)
const savingAction = ref<SavingAction>(null)

const param = computed(() => paramsStore.getParamByName(field.name))
const metadata = computed(() => param.value?.prompt ?? null)
const currentValue = computed(() => param.value?.value ?? metadata.value?.default_value ?? '')
const canEdit = computed(() => privilegeStore.hasPrivilege(parameterEditPrivilege(field.name)))
const saving = computed(() => savingAction.value !== null)
const { value: draft, dirty, conflicted, discard, beginSave } = useSettingDraft(
    () => currentValue.value, () => field.name, () => canEdit.value,
)
const editor = ref<InstanceType<typeof CodeEditor>>()

// The executor defaults enumerate their stages even when a custom draft omits some.
const sharedStages: Record<string, string[]> = {
    'ai.galaris-operating-prompt': ['work', 'chat', 'voice'],
    'ai.conversation-action-policy': ['chat', 'voice'],
    'ai.goal-tracking-system-prompt': ['goal-tracking'],
    'ai.planner-system-prompt': ['planner'],
    'ai.work-objective-system-prompt': ['work-objective'],
    'ai.topic-resolution-system-prompt': ['topic'],
    'ai.topic-continuity-system-prompt': ['topic'],
}
const stages = computed(() => {
    const tags = metadata.value?.default_value?.matchAll(/^\s*\{\{#if stage:([\w-]+)\}\}\s*$/gm)
    const codes = sharedStages[field.name] ?? Array.from(tags ?? [], match => match[1]!)
    return [...new Set(codes)].map(value => ({
        value, label: `${t('promptEditor.stages.' + value)} · ${value}`,
    }))
})

function insertCondition(kind: 'stage' | 'service', code: string) {
    if (!canEdit.value || saving.value || !code) return
    editor.value?.wrapSelection(`{{#if ${kind}:${code}}}`, '{{/if}}')
}

const status = computed(() => {
    if (metadata.value?.default_changed) {
        return { color: 'warning', textColor: 'dark', icon: 'upgrade', label: t('promptEditor.statusUpdate') }
    }
    if (metadata.value?.customized) {
        return { color: 'secondary', textColor: 'white', icon: 'edit', label: t('promptEditor.statusCustom') }
    }
    return { color: 'positive', textColor: 'white', icon: 'sync', label: t('promptEditor.statusDefault') }
})
const diffLines = computed(() => buildLineDiff(metadata.value?.default_value ?? '', draft.value))

function buildLineDiff(defaultValue: string, editedValue: string): DiffLine[] {
    const before = defaultValue.split('\n')
    const after = editedValue.split('\n')
    const lengths = Array.from({ length: before.length + 1 }, () =>
        Array<number>(after.length + 1).fill(0))
    for (let left = before.length - 1; left >= 0; left -= 1) {
        for (let right = after.length - 1; right >= 0; right -= 1) {
            lengths[left][right] = before[left] === after[right]
                ? lengths[left + 1][right + 1] + 1
                : Math.max(lengths[left + 1][right], lengths[left][right + 1])
        }
    }
    const result: DiffLine[] = []
    let left = 0
    let right = 0
    while (left < before.length && right < after.length) {
        if (before[left] === after[right]) {
            result.push({ kind: 'same', text: before[left] })
            left += 1
            right += 1
        } else if (lengths[left + 1][right] >= lengths[left][right + 1]) {
            result.push({ kind: 'removed', text: before[left] })
            left += 1
        } else {
            result.push({ kind: 'added', text: after[right] })
            right += 1
        }
    }
    while (left < before.length) result.push({ kind: 'removed', text: before[left++] })
    while (right < after.length) result.push({ kind: 'added', text: after[right++] })
    return result
}

function diffMarker(kind: DiffKind): string {
    if (kind === 'added') return '+ '
    if (kind === 'removed') return '- '
    return '  '
}

function notify(ok: boolean): void {
    $q.notify({
        type: ok ? 'positive' : 'negative',
        message: t(ok ? 'configuration.saved' : 'configuration.saveError'),
        timeout: ok ? 1400 : 3000,
    })
}

async function persist(value: string | null, action: PersistAction, acceptConflict = false): Promise<boolean> {
    if (!canEdit.value || saving.value || (conflicted.value && !acceptConflict)) return false
    const finish = beginSave(acceptConflict)
    savingAction.value = action
    try {
        await paramsStore.updateParam(field.name, value, false, action === 'save' ? undefined : action)
        const current = finish(true)
        if (current) notify(true)
        return current
    } catch {
        if (finish(false)) notify(false)
        return false
    } finally {
        savingAction.value = null
    }
}

function save(acceptConflict = false): void {
    void persist(draft.value, 'save', acceptConflict)
}

function keepCustom(): void {
    void persist(currentValue.value, 'keep_custom')
}

function openUseDefaultDialog(): void {
    useDefaultDialog.value = true
}

async function useDefault(): Promise<void> {
    if (await persist(null, 'use_default')) useDefaultDialog.value = false
}
</script>

<style scoped>
.prompt-editor {
    background: color-mix(in srgb, var(--q-primary) 2%, transparent);
}

.prompt-editor__conflict {
    border: 1px solid rgba(245, 124, 0, 0.35);
}

.prompt-editor__diff {
    border: 1px solid rgba(0, 0, 0, 0.12);
    border-radius: 6px;
    overflow: hidden;
}

.prompt-editor__diff > .row {
    padding: 8px 12px 0;
}

.prompt-editor__diff-lines {
    margin: 0;
    padding: 8px 0 12px;
    max-height: 420px;
    overflow: auto;
    font-family: ui-monospace, SFMono-Regular, Menlo, Consolas, monospace;
    font-size: 12px;
    line-height: 1.55;
}

.prompt-editor__diff-line {
    display: block;
    min-width: max-content;
    padding: 0 12px;
    white-space: pre-wrap;
}

.prompt-editor__diff-line--added {
    background: rgba(33, 186, 69, 0.12);
}

.prompt-editor__diff-line--removed {
    background: rgba(193, 0, 21, 0.11);
}

.prompt-editor__diff-marker {
    display: inline-block;
    width: 22px;
    user-select: none;
}

.prompt-editor__dialog {
    width: min(520px, calc(100vw - 32px));
}

body.body--dark .prompt-editor__diff {
    border-color: rgba(255, 255, 255, 0.16);
}

@media (max-width: 1023px) {
    .prompt-editor :deep(.q-banner__actions) {
        padding-left: 0;
        padding-top: 12px;
    }
}
</style>
