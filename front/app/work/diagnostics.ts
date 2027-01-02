import type { Component } from 'vue'

export interface WorkDiagnosticsContribution {
  component: Component
  canUse(hasPrivilege: (privilege: string) => boolean): boolean
}

export let workDiagnostics: WorkDiagnosticsContribution | undefined

export function configureWorkDiagnostics(provider?: WorkDiagnosticsContribution) {
  workDiagnostics = provider
}
