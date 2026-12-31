import type { BridgeSettingsContribution } from './settingsTypes'
import type { Component } from 'vue'

export interface SettingsModule {
    default?: BridgeSettingsContribution
    promptServiceSelect?: Component
    messagingSetupComponents?: Record<string, Component>
}

export let promptServiceSelect: Component | undefined
export let messagingSetupComponents: Record<string, Component> = {}
export let messagingBridgeSettings: BridgeSettingsContribution[] = []
export let processBridgeSettings: BridgeSettingsContribution[] = []
export let harnessOverviewSettings: BridgeSettingsContribution[] = []
export let workExecutionSettings: BridgeSettingsContribution[] = []

export function configureSettings(modules: SettingsModule[]) {
    const contributions = modules.map(module => module.default)
        .filter((item): item is BridgeSettingsContribution => Boolean(item?.kind))
    promptServiceSelect = modules.find(module => module.promptServiceSelect)?.promptServiceSelect
    messagingSetupComponents = Object.fromEntries(
        modules.flatMap(module => Object.entries(module.messagingSetupComponents ?? {})),
    )
    messagingBridgeSettings = contributions.filter(item => item.area === 'messaging')
        .sort((left, right) => left.label.localeCompare(right.label))
    processBridgeSettings = contributions.filter(item => item.area === 'process')
    harnessOverviewSettings = contributions.filter(item => item.area === 'harness' && item.placement === 'overview')
    workExecutionSettings = contributions.filter(item => item.workExecutionComponent)
}
