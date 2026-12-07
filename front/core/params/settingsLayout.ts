import type { SettingField } from './settingsTypes'
import {
    dreamFields, memoryAutomationFields, workBudgetFields, workCollaborationFields,
    workCreationFields, workRetryFields, workSchedulerFields,
} from './settingsCatalog'

// Presentation only: retain the field definitions and their saving contracts.
export const dreamActivityFields = dreamFields.filter(field =>
    ['DREAM_ENABLED', 'DREAM_FILE_RESCAN_SCHEDULE'].includes(field.name),
)
export const dreamTopicFields = dreamFields.filter(field => (
    field.name === 'DREAM_TOPIC_CREATION_MODE' || field.input === 'prompt'
))
export const dreamRuntimeFields = dreamFields.filter(field => (
    !dreamActivityFields.some(item => item.name === field.name)
    && !dreamTopicFields.some(item => item.name === field.name)
))

export const memoryMaintenanceGroups = [
    { key: 'duplicates', prefix: 'MEMORY_DUPLICATE_' },
    { key: 'contradictions', prefix: 'MEMORY_CONTRADICTION_' },
    { key: 'aging', prefix: 'MEMORY_AGING_' },
].map(group => ({
    key: group.key,
    fields: memoryAutomationFields.filter(field => field.name.startsWith(group.prefix)),
}))
export const memoryRuntimeFields = memoryAutomationFields.filter(field => (
    !memoryMaintenanceGroups.some(group => group.fields.some(item => item.name === field.name))
))

const essentialBudgetNames = new Set([
    'WORK_ROOT_MAX_TOKENS', 'WORK_ROOT_MAX_COST', 'WORK_ROOT_MAX_SECONDS',
])
export const workGroups: { key: string; icon: string; fields: SettingField[]; advanced?: boolean }[] = [
    { key: 'scheduler', icon: 'play_circle', fields: workSchedulerFields.map(field => ({
        ...field, advanced: field.advanced || field.name === 'WORK_SCHEDULER_LEASE_SECONDS',
    })) },
    { key: 'budgets', icon: 'speed', fields: workBudgetFields.map(field => ({
        ...field, advanced: !essentialBudgetNames.has(field.name),
    })) },
    { key: 'creation', icon: 'edit_note', fields: workCreationFields, advanced: true },
    { key: 'retries', icon: 'replay', fields: workRetryFields, advanced: true },
    { key: 'collaboration', icon: 'groups', fields: workCollaborationFields, advanced: true },
]
