import type { Component } from 'vue'

export interface WorkDiagnosticsContribution {
  component: Component
  canUse(hasPrivilege: (privilege: string) => boolean): boolean
}

const providers = import.meta.glob<{ default: WorkDiagnosticsContribution }>('../../core/util/composition/workDiagnostics.ts', { eager: true })
export const workDiagnostics = Object.values(providers)[0]?.default
