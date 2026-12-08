<template>
    <q-page v-if="canViewSection" class="preferences-section q-pa-md">
        <PageHeader :icon="navigationIcon(currentSection.icon)"
            :title="t('configuration.pageTitle', { name: t(currentSection.titleKey) })"
            :description="t(currentSection.descriptionKey)"
        />

        <q-banner v-if="paramsRead.error" role="alert" class="q-mb-md">
            {{ paramsRead.accessDenied ? t('common.catalogueAccessDenied') : paramsRead.hasSnapshot
                ? t('common.catalogueStale') : apiErrorDetail(paramsRead.error) ?? t('common.anError') }}
            <template #action><q-btn color="primary" :label="t('common.retry')" :loading="paramsRead.pending" @click="retryParameters" /></template>
        </q-banner>

        <div v-if="paramsRead.pending && !paramsRead.hasSnapshot" class="row justify-center q-pa-lg">
            <q-spinner color="primary" size="3em" />
        </div>

        <div v-else-if="!paramsRead.error || paramsRead.hasSnapshot" class="params-form" :class="{ 'params-form--harnesses': section === 'harnesses' }">
            <template v-if="section === 'system'">
                <SettingsBlock :title="t('systemSettings.general')" icon="settings">
                    <SettingsFields :fields="systemFields" />
                </SettingsBlock>
                <PlatformSmtpSettings :can-test="canEdit" />
            </template>
            <q-card v-else flat :bordered="section !== 'harnesses'" class="settings-content">
                <q-tab-panels :model-value="section" class="settings-panels">
                    <q-tab-panel name="language" class="settings-panel">
                        <div class="text-h6 text-primary q-mb-sm">{{ t('languageSettings.title') }}</div>
                        <div class="text-body2 text-grey-7 q-mb-lg">{{ t('languageSettings.subtitle') }}</div>
                        <SettingsFields :fields="languageFields" :columns="2" />
                    </q-tab-panel>

                    <q-tab-panel name="messaging" class="settings-panel">
                        <MessagingSettingsPanel />
                    </q-tab-panel>

                    <q-tab-panel name="memory" class="settings-panel">
                        <MemorySettingsPanel />
                    </q-tab-panel>

                    <q-tab-panel name="dream" class="settings-panel">
                        <DreamSettingsPanel />
                    </q-tab-panel>

                    <q-tab-panel name="voice" class="settings-panel">
                        <div class="text-h6 text-primary q-mb-sm">{{ t('voiceSettings.title') }}</div>
                        <div class="text-body2 text-grey-7 q-mb-md">{{ t('voiceSettings.subtitle') }}</div>
                        <q-banner rounded class="settings-guide q-mb-lg">
                            <template #avatar><q-icon name="record_voice_over" color="primary" size="md" /></template>
                            {{ t('voiceSettings.providerHint') }}
                        </q-banner>
                        <SettingsBlock :title="t('configuration.layout.calls')" icon="call">
                            <SettingsFields :fields="voiceFields.filter(field => !field.advanced)" />
                        </SettingsBlock>
                        <SettingsBlock :title="t('configuration.advanced')" icon="tune" advanced>
                            <SettingsFields :fields="voiceFields.filter(field => field.advanced)" :columns="2" :expand-advanced="false" />
                        </SettingsBlock>
                    </q-tab-panel>

                    <q-tab-panel name="process" class="settings-panel">
                        <div class="text-h6 text-primary q-mb-sm">{{ t('processSettings.title') }}</div>
                        <div class="text-body2 text-grey-7 q-mb-lg">{{ t('processSettings.subtitle') }}</div>
                        <SettingsBlock :title="t('processSettings.fields.engine')" icon="account_tree">
                            <SettingsFields :fields="processGeneralFields" />
                        </SettingsBlock>
                        <BridgeSettingsPanel
                            v-if="processBridge"
                            :contribution="processBridge"
                            organized
                        />
                        <SettingsBlock :title="t('configuration.tuning')" icon="tune" advanced class="q-mt-lg">
                            <div v-for="group in processTuningGroups" :key="group.key" class="q-mb-md">
                                <h3 class="text-subtitle2">{{ t(`configuration.layout.${group.key}`) }}</h3>
                                <SettingsFields :fields="group.fields" :columns="2" :expand-advanced="false" />
                            </div>
                        </SettingsBlock>
                    </q-tab-panel>

                    <q-tab-panel name="work_items" class="settings-panel">
                        <WorkSettingsPanel />
                    </q-tab-panel>

                    <q-tab-panel name="harnesses" class="settings-panel settings-panel--harnesses">
                        <template v-if="!harnessOverview">
                            <div class="text-h6 text-primary q-mb-sm">{{ t('harnessSettings.title') }}</div>
                            <div class="text-body2 text-grey-7 q-mb-lg">{{ t('harnessSettings.subtitle') }}</div>
                        </template>

                        <BridgeSettingsPanel
                            v-if="harnessOverview"
                            :contribution="harnessOverview"
                            :show-guide="false"
                            organized
                        />

                        <PreferencesMenuGrid
                            v-else-if="harnessMenuItems.length"
                            :items="harnessMenuItems"
                        />

                        <q-banner v-else rounded class="settings-guide">
                            {{ t('harnessSettings.noProviders') }}
                        </q-banner>
                    </q-tab-panel>

                    <q-tab-panel name="search" class="settings-panel">
                        <div class="text-h6 text-primary q-mb-sm">{{ t('searchSettings.title') }}</div>
                        <div class="text-body2 text-grey-7 q-mb-lg">{{ t('searchSettings.subtitle') }}</div>
                        <SettingsFields :fields="searchFields" :columns="2" />
                    </q-tab-panel>

                    <q-tab-panel name="janus" class="settings-panel">
                        <div class="text-h6 text-primary q-mb-md">{{ t('params.janus') }}</div>
                        <q-banner rounded class="settings-guide q-mb-lg">
                            <template #avatar><q-avatar color="primary" text-color="white" icon="hub" /></template>
                            <div class="text-subtitle1 text-weight-medium">{{ t('params.janusGuideTitle') }}</div>
                            <div class="text-body2 q-mt-xs">{{ t('params.janusGuideDescription') }}</div>
                            <div class="janus-api-url q-mt-md">
                                <code>{{ janusApiUrl }}</code>
                                <q-btn :aria-label="t('params.janusCopyApiUrl')" flat round dense icon="content_copy" @click="copyJanusApiUrl">
                                    <q-tooltip>{{ t('params.janusCopyApiUrl') }}</q-tooltip>
                                </q-btn>
                            </div>
                            <q-btn
                                to="/user/tokens"
                                outline
                                color="primary"
                                icon="key"
                                :label="t('params.janusTokensLink')"
                                no-caps
                                class="q-mt-md"
                            />
                        </q-banner>
                        <q-input
                            v-model="janusAliases"
                            outlined
                            dense
                            clearable
                            :label="paramLabel('janus.aliases')"
                            :readonly="!canEdit"
                            :loading="savingJanus"
                            @blur="saveJanus()"
                        />
                        <SettingDraftConflict v-if="janusConflict && canEdit" :saving="savingJanus"
                            @discard="discardJanus" @save="saveJanus(true)" />
                        <div class="text-caption text-grey-7 q-mt-xs">{{ paramDescription('janus.aliases') }}</div>
                    </q-tab-panel>

                    <q-tab-panel name="instructions" class="settings-panel">
                        <div class="text-h6 text-primary q-mb-xs">{{ t('params.agentInstructions') }}</div>
                        <div class="text-body2 text-grey-7 q-mb-lg">{{ t('params.executorInstructionsHelp') }}</div>
                        <SettingsBlock v-for="field in instructionFields" :key="field.name"
                            :title="t(field.labelKey)" :description="field.descriptionKey ? t(field.descriptionKey) : undefined"
                            icon="description" advanced>
                            <SettingsFields :fields="[field]" />
                        </SettingsBlock>
                        <template v-if="canViewAudioPrompts">
                            <SettingsBlock :title="t('audioSettings.meetingTitle')" :description="t('audioSettings.meetingHint')" icon="groups" advanced>
                                <SettingsFields :fields="audioSummaryFields(audioMeetingSummaryFields)" />
                            </SettingsBlock>
                            <SettingsBlock :title="t('audioSettings.videoTitle')" :description="t('audioSettings.videoHint')" icon="movie" advanced>
                                <SettingsFields :fields="audioSummaryFields(audioVideoSummaryFields)" />
                            </SettingsBlock>
                        </template>
                    </q-tab-panel>

                    <q-tab-panel name="logs" class="settings-panel">
                        <SettingsBlock :title="t('params.logs.retentionTitle')"
                            :description="t('params.logs.retentionHint')" icon="history">
                            <SettingsFields :fields="traceRetentionFields" :columns="2" />
                        </SettingsBlock>
                        <LogCleanupPanel />
                    </q-tab-panel>
                </q-tab-panels>
            </q-card>
        </div>
        <div class="q-mt-md">
            <q-btn outline  color="primary" icon="arrow_back" :label="t('common.back')" to="/params" />
        </div>
    </q-page>
</template>

<script setup lang="ts">
import { navigationIcon } from '@/core/navigation'
import { computed, ref, watch } from 'vue'
import { copyToClipboard, useQuasar } from 'quasar'
import { useI18n } from 'vue-i18n'
import { PageHeader, defineAsyncView } from '@/core/util'
import { storeCatalogueReadState } from '@/core/util/facade'
import { apiErrorDetail } from '@/core/api'
import { harnessBridgeSettings, harnessOverviewSettings, processBridgeSettings } from '../bridgeSettings'
import {
    audioMeetingSummaryFields,
    audioVideoSummaryFields,
    executorInstructionFields,
    goalFields,
    languageFields,
    processAdvancedFields,
    processGeneralFields,
    searchFields,
    systemFields,
    traceRetentionFields,
    voiceFields,
} from '../settingsCatalog'
import { useParamsStore } from '../stores/paramsStore'
import { parameterReadPrivileges, sectionPrivileges } from '../access'
import BridgeSettingsPanel from './BridgeSettingsPanel.vue'
import PlatformSmtpSettings from './PlatformSmtpSettings.vue'
import PreferencesMenuGrid from './PreferencesMenuGrid.vue'
import SettingsFields from './SettingsFields.vue'
import SettingsBlock from './SettingsBlock.vue'
import SettingDraftConflict from './SettingDraftConflict.vue'
import { useSettingDraft } from '../useSettingDraft'
import type { SettingField } from '../settingsTypes'
import { usePrivilegeStore } from '@/core/authorize'
import { harnessSettingsPath, preferenceSections, type PreferenceSectionKey } from '../presentation'

const DreamSettingsPanel = defineAsyncView(() => import('./DreamSettingsPanel.vue'))
const LogCleanupPanel = defineAsyncView(() => import('./LogCleanupPanel.vue'))
const MemorySettingsPanel = defineAsyncView(() => import('./MemorySettingsPanel.vue'))
const MessagingSettingsPanel = defineAsyncView(() => import('./MessagingSettingsPanel.vue'))
const WorkSettingsPanel = defineAsyncView(() => import('./WorkSettingsPanel.vue'))

const { section } = defineProps<{ section: PreferenceSectionKey }>()

const { t } = useI18n()
const $q = useQuasar()
const paramsStore = useParamsStore()
const paramsRead = storeCatalogueReadState(paramsStore, 'params')
const privilegeStore = usePrivilegeStore()
const instructionFields = computed(() => [...executorInstructionFields, ...goalFields]
    .filter(field => privilegeStore.hasAnyPrivilege(parameterReadPrivileges(field.name))))
const canViewAudioPrompts = computed(() => privilegeStore.hasAnyPrivilege(parameterReadPrivileges(audioMeetingSummaryFields[0]!.name)))
const canViewSection = computed(() => privilegeStore.hasAnyPrivilege(sectionPrivileges(section)))
const canEdit = computed(() => !paramsRead.accessDenied && privilegeStore.hasPrivilege(sectionPrivileges(section)[1] ?? ''))
const currentSection = computed(() => preferenceSections.find(item => item.key === section) ?? preferenceSections[0])
const janusAliasesName = 'janus.aliases'
const savingJanus = ref(false)
const { value: janusAliases, dirty: janusDirty, conflicted: janusConflict, discard: discardJanus, beginSave: beginJanusSave } = useSettingDraft(
    () => paramsStore.getParamValue(janusAliasesName), () => section, () => section === 'janus' && canEdit.value,
)
const janusApiUrl = `${window.location.origin}/api/janus/openai`
const retentionFields = processAdvancedFields.filter(field => field.name.startsWith('PROCESS_RETENTION_'))
const processTuningGroups = [
    { key: 'execution', fields: processAdvancedFields.filter(field => !retentionFields.includes(field)) },
    { key: 'retention', fields: retentionFields },
]
function audioSummaryFields(fields: SettingField[]): SettingField[] {
    return fields.map(field => ({ ...field, advanced: !field.name.includes('-final-') }))
}
const processBridge = computed(() => processBridgeSettings[0])
const harnessOverview = computed(() => harnessOverviewSettings[0])
const harnessMenuItems = computed(() => harnessBridgeSettings
    .filter(contribution => contribution.isAvailable?.() ?? true)
    .map(contribution => ({
        key: contribution.kind,
        title: contribution.label,
        description: t('harnessSettings.providerSubtitle', { name: contribution.label }),
        icon: contribution.icon,
        to: harnessSettingsPath(contribution.kind),
    })))

function paramI18nKey(name: string): string {
    return name.replace(/[.-]/g, '_')
}

function paramLabel(name: string): string {
    return t(`params.def.${paramI18nKey(name)}.label`)
}

function paramDescription(name: string): string {
    return t(`params.def.${paramI18nKey(name)}.description`)
}

async function saveJanus(acceptConflict = false): Promise<void> {
    if (!canEdit.value || !janusDirty.value || savingJanus.value || (janusConflict.value && !acceptConflict)) return
    const finish = beginJanusSave(acceptConflict)
    const name = paramLabel(janusAliasesName)
    savingJanus.value = true
    try {
        await paramsStore.updateParam(janusAliasesName, janusAliases.value)
        if (finish(true)) $q.notify({ type: 'positive', message: t('params.updated', { name }), timeout: 1600 })
    } catch {
        if (finish(false)) $q.notify({ type: 'negative', message: t('params.updateError', { name }) })
    } finally {
        savingJanus.value = false
    }
}

async function copyJanusApiUrl(): Promise<void> {
    await copyToClipboard(janusApiUrl)
    $q.notify({ type: 'positive', message: t('params.janusApiCopied'), timeout: 1500 })
}

async function retryParameters(): Promise<void> {
    await paramsStore.fetchParams(true)
}

watch([() => section, canViewSection], async ([, allowed]) => {
    if (!allowed) return
    await Promise.all([
        ...(section === 'instructions' || privilegeStore.hasAnyPrivilege(sectionPrivileges(section).slice(0, 2)) ? [paramsStore.fetchParams()] : []),
        ...(section === 'harnesses' ? harnessBridgeSettings.map(contribution => contribution.refreshAvailability?.()) : []),
    ])
}, { immediate: true })
</script>

<style scoped>
.params-form {
    max-width: 1280px;
}

.settings-content {
    min-width: 0;
}
.params-form--harnesses { max-width: none; }
.settings-panel.settings-panel--harnesses { padding: 0; }

.settings-panels {
    background: transparent;
}

.settings-panel {
    padding: 24px;
}

.settings-guide {
    color: inherit;
    background: var(--solaire-blue-light);
}
body.body--dark .settings-guide { background: var(--solaire-blue-dark); }

.janus-api-url {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 8px 12px;
    border-radius: 6px;
    background: rgba(0, 0, 0, 0.06);
}

.janus-api-url code {
    overflow-wrap: anywhere;
}

@media (max-width: 1023px) {
    .preferences-section {
        padding: 12px;
    }

    .settings-panel {
        padding: 16px;
    }
}

@media (max-width: 599px) {
    .preferences-section {
        padding: 8px;
    }

    .settings-panel {
        padding: 12px;
    }
}
</style>
