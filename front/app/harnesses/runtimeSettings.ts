import type { SettingField } from '@/core/params'

export const plannerFields: SettingField[] = [
    {
        name: 'ai.planner-system-prompt',
        labelKey: 'workSettings.fields.plannerSystemPrompt',
        descriptionKey: 'workSettings.fields.plannerSystemPromptHint',
        input: 'prompt',
        advanced: false,
    },
    {
        name: 'WORK_PLAN_MAX_DEPTH',
        labelKey: 'workSettings.fields.planDepth',
        descriptionKey: 'workSettings.fields.planDepthHint',
        input: 'integer',
        min: 1,
        max: 10,
    },
    {
        name: 'WORK_PLAN_MAX_LEAVES',
        labelKey: 'workSettings.fields.planLeaves',
        descriptionKey: 'workSettings.fields.planLeavesHint',
        input: 'integer',
        min: 1,
        max: 250,
    },
]


export const executionLimitFields: SettingField[] = [
  {
    name: 'WORK_AGENT_MAX_REQUESTS',
    labelKey: 'workSettings.fields.maxRequests',
    descriptionKey: 'workSettings.fields.maxRequestsHint',
    input: 'integer', min: 1, max: 500,
  },
  {
    name: 'WORK_AGENT_MAX_TOOL_CALLS',
    labelKey: 'workSettings.fields.maxToolCalls',
    descriptionKey: 'workSettings.fields.maxToolCallsHint',
    input: 'integer', min: 1, max: 5000,
  },
]

export const inputFields: SettingField[] = [{
  name: 'PYDANTIC_AI_BINARY_INPUT_MAX_BYTES',
  labelKey: 'harnesses.inputFiles.maxBytes',
  descriptionKey: 'harnesses.inputFiles.hint',
  input: 'integer', sizeUnit: 'bytes', min: 1024, max: 1_048_576_000,
}]
